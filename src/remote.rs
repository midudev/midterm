//! Control remoto desde el móvil: tus agentes y terminales, en una web que abres con un QR.
//!
//! midterm abre una conexión hacia fuera con un relé (un Worker de Cloudflare, ver `remote/`
//! en el repositorio) y tu móvil abre otra; el relé solo las junta. Todo lo que se dicen va
//! cifrado con AES-256-GCM con una clave que solo tienen ellos dos: va en el QR, detrás del `#`
//! de la dirección, que el navegador nunca manda al servidor. Así el relé no puede leer tus
//! terminales ni escribir en ellas.
//!
//! Este módulo es la conexión (en su propio hilo, que duerme mientras no pasa nada), lo que se
//! guarda y la protección contra mensajes repetidos. Qué se enseña y qué hace cada orden lo
//! decide la App en el hilo principal (`app/remoteglue.rs`).

pub mod link;
mod peers;
pub mod screen;

use std::collections::HashMap;
use std::io::{self, Read, Write};
#[cfg(windows)]
use std::net::UdpSocket as Wake;
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream as Wake;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Weak};
use std::time::{Duration, Instant};

#[cfg(unix)]
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use serde_json::{json, Value};
use winit::event_loop::EventLoopProxy;

use crate::pane::UserEvent;
use link::{Key, Msg, Ws, TO_HOST, TO_PHONE, TO_PUSH};
use peers::Peers;
use screen::Mirror;

/// El relé por defecto (se cambia con `MIDTERM_REMOTE_RELAY` o `relay` en `remote.json`).
pub const DEFAULT_RELAY: &str = "https://midterm-remote.midudev.workers.dev";

/// Mientras un móvil mira un panel con salida, cada cuánto se le manda lo nuevo; y en calma.
const FRAME_FAST: Duration = Duration::from_millis(50);
const FRAME_CALM: Duration = Duration::from_millis(250);
/// Tras este rato sin salida, el panel se mira con calma.
const CALM_AFTER: Duration = Duration::from_secs(2);
/// Cada cuánto se le pregunta a la App por las sesiones mientras hay algún móvil.
const TICK: Duration = Duration::from_secs(1);
/// Latido con el relé, y lo que se espera sin noticias suyas antes de reconectar.
const PING: Duration = Duration::from_secs(30);
const DEAD: Duration = Duration::from_secs(75);
/// Un mensaje del móvil más viejo (o del futuro) que esto se descarta: así nadie puede
/// repetir una orden que grabó.
const FRESH_MS: u64 = 120_000;

// ───────────────────────── Lo que se guarda ─────────────────────────

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct Saved {
    pub key: Option<String>,
    #[serde(default)]
    pub on: bool,
    pub relay: Option<String>,
}

fn saved_path() -> PathBuf {
    crate::config::data_dir().join(if cfg!(windows) { "remote.dat" } else { "remote.json" })
}

pub fn load() -> io::Result<Saved> {
    load_from(&saved_path())
}

#[cfg(windows)]
fn load_from(path: &Path) -> io::Result<Saved> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const REPARSE_POINT: u32 = 0x400;
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(OPEN_REPARSE_POINT).open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        other => other?,
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & REPARSE_POINT != 0 || meta.len() > 32768 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut bytes = Vec::new();
    file.take(32768).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&ffi::win32::remote::unprotect(&bytes)?)?)
}

#[cfg(windows)]
fn wake_pair() -> io::Result<(Wake, Wake)> {
    let sender = Wake::bind(("127.0.0.1", 0))?;
    let receiver = Wake::bind(("127.0.0.1", 0))?;
    receiver.connect(sender.local_addr()?)?;
    sender.connect(receiver.local_addr()?)?;
    Ok((sender, receiver))
}

#[cfg(unix)]
fn load_from(path: &Path) -> io::Result<Saved> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        other => other?,
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
        || meta.len() > 16 * 1024
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(serde_json::from_reader(io::BufReader::new(file.take(16 * 1024)))?)
}

pub fn save(s: &Saved) -> io::Result<()> {
    save_to(&saved_path(), s)
}

fn save_to(path: &Path, s: &Saved) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    crate::os::private_dir().create(dir)?;
    // Fichero exclusivo 0600 en el mismo volumen. Nunca se trunca ni se sigue un temporal previo.
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    serde_json::to_writer_pretty(&mut tmp, s)?;
    #[cfg(windows)]
    tmp.write_all(&ffi::win32::remote::protect(&serde_json::to_vec(s)?)?)?;
    tmp.as_file().sync_all()?;
    crate::os::persist_profile_file(tmp, path)
}

pub fn relay_url(saved: &Saved) -> String {
    let raw = std::env::var("MIDTERM_REMOTE_RELAY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| saved.relay.clone())
        .unwrap_or_else(|| DEFAULT_RELAY.to_string());
    let trimmed = raw.trim().trim_end_matches('/');
    // Normalizamos el host a minúsculas solo si la URL ya es un relé válido.
    if link::valid_relay(trimmed) {
        if let Some(u) = link::parse_url(trimmed) {
            let scheme = if u.tls { "https" } else { "http" };
            let default_port = if u.tls { 443 } else { 80 };
            return if u.port == default_port {
                format!("{scheme}://{}", u.host)
            } else {
                format!("{scheme}://{}:{}", u.host, u.port)
            };
        }
    }
    trimmed.to_string()
}

/// La dirección que abre el móvil (la del QR).
pub fn pair_url(relay: &str, key: &Key) -> String {
    format!("{relay}/#{}", key.b64())
}

// ───────────────────────── Hilo de la conexión ─────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum LinkState {
    Connecting,
    Online,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub visible: bool,
}

/// Lo que el hilo le cuenta a la App.
#[derive(Debug)]
pub enum Event {
    /// Otra instancia desactivó el acceso o cambió la clave.
    Revoked,
    Link(LinkState),
    Phones(Vec<Phone>),
    /// Una orden de un móvil, ya descifrada y comprobada.
    Msg {
        phone: String,
        msg: Value,
    },
    /// Mientras hay móviles: buen momento para mandarles el estado de las sesiones.
    Tick,
}

/// Una orden en la cola del bucle de ventanas no puede sobrevivir a su enlace.
pub struct Pending {
    link: Weak<()>,
    event: Event,
}

impl Pending {
    pub fn current(self) -> Option<Event> {
        self.link.upgrade().map(|_| self.event)
    }
}

enum Cmd {
    Send { to: Option<String>, msg: Value },
    Push { msg: Value, topic: String },
    View { phone: String, mirror: Box<Mirror> },
    Unview { phone: String },
    Forget,
    Stop,
}

/// El control remoto en marcha.
pub struct Remote {
    _lifetime: Arc<()>,
    tx: mpsc::Sender<Cmd>,
    wake: Wake,
    pub key: Key,
    pub relay: String,
    pub link: LinkState,
    pub phones: Vec<Phone>,
    /// El estado de las sesiones que tienen los móviles (para no repetirlo).
    pub sent_state: String,
    /// `caffeinate`: el Mac no se duerme solo mientras esté activo.
    #[cfg(target_os = "macos")]
    awake: Option<std::process::Child>,
}

impl Remote {
    pub fn start(proxy: EventLoopProxy<UserEvent>, key: Key, relay: String) -> Option<Remote> {
        if !link::valid_relay(&relay) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        #[cfg(unix)]
        let (wake, wake_rx) = Wake::pair().ok()?;
        #[cfg(windows)]
        let (wake, wake_rx) = wake_pair().ok()?;
        wake.set_nonblocking(true).ok()?;
        wake_rx.set_nonblocking(true).ok()?;
        let (k, url) = (key.clone(), relay.clone());
        let lifetime = Arc::new(());
        let link = Arc::downgrade(&lifetime);
        std::thread::Builder::new().name("remote".into()).spawn(move || run(proxy, k, url, rx, wake_rx, link)).ok()?;
        #[cfg(target_os = "macos")]
        let awake = std::process::Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok();
        Some(Remote {
            _lifetime: lifetime,
            tx,
            wake,
            key,
            relay,
            link: LinkState::Connecting,
            phones: Vec::new(),
            sent_state: String::new(),
            #[cfg(target_os = "macos")]
            awake,
        })
    }

    fn cmd(&self, c: Cmd) {
        if self.tx.send(c).is_ok() {
            #[cfg(unix)]
            let _ = (&self.wake).write(&[1]);
            #[cfg(windows)]
            let _ = self.wake.send(&[1]);
        }
    }

    /// Un mensaje para un móvil (o para todos).
    pub fn send(&self, to: Option<&str>, msg: Value) {
        self.cmd(Cmd::Send { to: to.map(str::to_string), msg });
    }

    /// Un aviso push para los móviles que no están mirando (el relé decide a quién).
    pub fn push(&self, msg: Value, topic: String) {
        self.cmd(Cmd::Push { msg, topic });
    }

    pub fn view(&self, phone: &str, mirror: Mirror) {
        self.cmd(Cmd::View { phone: phone.to_string(), mirror: Box::new(mirror) });
    }

    pub fn unview(&self, phone: &str) {
        self.cmd(Cmd::Unview { phone: phone.to_string() });
    }

    /// Que el relé olvide los avisos de los móviles (al cambiar de clave).
    pub fn forget(&self) {
        self.cmd(Cmd::Forget);
    }

    pub fn url(&self) -> String {
        pair_url(&self.relay, &self.key)
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.cmd(Cmd::Stop);
        #[cfg(target_os = "macos")]
        if let Some(mut c) = self.awake.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// El nombre del Mac («MacBook Pro de …»), para el móvil.
#[cfg(not(target_os = "macos"))]
pub fn computer_name() -> String {
    crate::os::hostname()
}

#[cfg(target_os = "macos")]
pub fn computer_name() -> String {
    std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Mac".into())
}

struct Net {
    link: Weak<()>,
    proxy: EventLoopProxy<UserEvent>,
    key: Key,
    rx: mpsc::Receiver<Cmd>,
    wake: Wake,
    views: HashMap<String, (Mirror, Instant)>,
    peers: Peers,
    stop: bool,
}

fn run(proxy: EventLoopProxy<UserEvent>, key: Key, relay: String, rx: mpsc::Receiver<Cmd>, wake: Wake, link: Weak<()>) {
    let mut net = Net { link, proxy, key, rx, wake, views: HashMap::new(), peers: Peers::default(), stop: false };
    let room = net.key.room();
    let url = format!("{relay}/ws/{room}?role=host");
    let mut failures = 0u32;
    while !net.stop {
        if !net.authorized() {
            break;
        }
        net.event(Event::Link(LinkState::Connecting));
        match Ws::connect(&url) {
            Ok(mut ws) => {
                failures = 0;
                net.event(Event::Link(LinkState::Online));
                net.session(&mut ws);
                ws.close();
                net.views.clear();
                net.peers.clear();
                net.event(Event::Phones(Vec::new()));
            },
            Err(e) => {
                failures += 1;
                net.event(Event::Link(LinkState::Failed(e.to_string())));
            },
        }
        if net.stop {
            break;
        }
        // Reintentos cada vez más espaciados (hasta medio minuto), atentos a la App.
        let wait = Duration::from_millis((500u64 << failures.min(6)).min(30_000));
        let until = Instant::now() + wait;
        while !net.stop && Instant::now() < until {
            net.wait(None, until - Instant::now());
            net.commands(None);
        }
    }
}

impl Net {
    /// Si otra ventana renueva el código, ninguna instancia debe reconectar con la clave anterior.
    fn authorized(&mut self) -> bool {
        if load().is_ok_and(|s| s.on && s.key.as_deref() == Some(&self.key.b64())) {
            return true;
        }
        self.stop = true;
        self.event(Event::Revoked);
        false
    }

    fn event(&self, e: Event) {
        let _ = self.proxy.send_event(UserEvent::Remote(Box::new(Pending { link: self.link.clone(), event: e })));
    }

    /// Espera a que llegue algo del relé o de la App, como mucho `timeout`. Devuelve si el
    /// relé tiene algo que leer.
    #[cfg(windows)]
    fn wait(&self, ws: Option<&Ws>, timeout: Duration) -> (bool, bool) {
        let ready = ffi::win32::remote::wait(&self.wake, ws.map(|s| (s.tcp(), s.wants_write())), timeout);
        while self.wake.recv(&mut [0u8; 64]).is_ok() {}
        ready
    }

    #[cfg(unix)]
    fn wait(&self, ws: Option<&Ws>, timeout: Duration) -> (bool, bool) {
        let ts = Timespec { tv_sec: timeout.as_secs() as i64, tv_nsec: timeout.subsec_nanos() as i64 };
        let mut wake_buf = [0u8; 64];
        let (readable, writable) = match ws {
            Some(ws) => {
                let mut flags = PollFlags::IN;
                if ws.wants_write() {
                    flags |= PollFlags::OUT;
                }
                let (sock, wake) = (ws.fd(), self.wake.as_fd());
                let mut fds = [PollFd::new(&sock, flags), PollFd::new(&wake, PollFlags::IN)];
                let _ = poll(&mut fds, Some(&ts));
                let r = fds[0].revents();
                (r.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR), r.contains(PollFlags::OUT))
            },
            None => {
                let wake = self.wake.as_fd();
                let mut fds = [PollFd::new(&wake, PollFlags::IN)];
                let _ = poll(&mut fds, Some(&ts));
                (false, false)
            },
        };
        while (&self.wake).read(&mut wake_buf).is_ok_and(|n| n > 0) {}
        (readable, writable)
    }

    /// Lo que pide la App. Sin conexión, lo que iba al relé se pierde (el móvil lo pedirá).
    /// Devuelve `false` si falló el envío por el WebSocket y conviene reconectar.
    fn commands(&mut self, mut ws: Option<&mut Ws>) -> bool {
        let mut ok = true;
        let mut forgot = false;
        while let Ok(c) = self.rx.try_recv() {
            if self.link.strong_count() == 0 && !matches!(c, Cmd::Forget | Cmd::Stop) {
                continue;
            }
            match c {
                Cmd::Stop => self.stop = true,
                Cmd::Send { to, msg } => {
                    if let Some(ws) = ws.as_deref_mut() {
                        ok &= self.send(ws, to.as_deref(), msg);
                    }
                },
                Cmd::Push { mut msg, topic } => {
                    let mut nonce = [0u8; 9];
                    if getrandom::fill(&mut nonce).is_err() {
                        continue;
                    }
                    msg["t"] = Value::String("push".into());
                    msg["ts"] = Value::from(jiff::Timestamp::now().as_millisecond());
                    msg["n"] = Value::String(link::b64(&nonce));
                    if let Some((ws, sealed)) =
                        ws.as_deref_mut().zip(self.key.seal(TO_PUSH, msg.to_string().as_bytes()))
                    {
                        let m = json!({ "t": "push", "data": link::b64(&sealed), "topic": topic });
                        if ws.send_text(&m.to_string()).is_err() {
                            ok = false;
                        }
                    }
                },
                Cmd::View { phone, mut mirror } => {
                    if let Some(ws) = ws.as_deref_mut().filter(|_| self.peers.visible(&phone)) {
                        if let Some(f) = mirror.frame() {
                            ok &= self.send(ws, Some(&phone), f);
                        }
                        self.views.insert(phone, (*mirror, Instant::now()));
                    }
                },
                Cmd::Unview { phone } => {
                    self.views.remove(&phone);
                },
                Cmd::Forget => {
                    if let Some(ws) = ws.as_deref_mut() {
                        if ws.send_text(r#"{"t":"forget"}"#).is_ok() {
                            forgot = true;
                        } else {
                            ok = false;
                        }
                    }
                },
            }
        }
        if forgot {
            if let Some(ws) = ws {
                let until = Instant::now() + Duration::from_millis(300);
                while ws.wants_write() && Instant::now() < until {
                    let (_, writable) = self.wait(Some(ws), until.saturating_duration_since(Instant::now()));
                    if writable && ws.flush().is_err() {
                        ok = false;
                        break;
                    }
                }
            }
        }
        ok
    }

    fn send(&mut self, ws: &mut Ws, to: Option<&str>, mut msg: Value) -> bool {
        let mut ok = true;
        self.peers.replies(to, &mut msg, |id, reply| {
            let Some(sealed) = self.key.seal(TO_PHONE, reply.to_string().as_bytes()) else { return };
            let mut out = Vec::with_capacity(8 + sealed.len());
            out.extend_from_slice(id.as_bytes());
            out.extend_from_slice(&sealed);
            if ws.send_binary(&out).is_err() {
                ok = false;
            }
        });
        ok
    }

    fn session(&mut self, ws: &mut Ws) {
        let mut last_rx = Instant::now();
        let mut last_ping = Instant::now();
        let mut last_tick = Instant::now();
        let mut last_check = Instant::now();
        loop {
            let now = Instant::now();
            // Cuánto dormir: deprisa si un móvil mira un panel que se mueve; si no, lo justo
            // para el latido y las sesiones.
            let mut timeout = PING.saturating_sub(now - last_ping);
            if !self.peers.is_empty() {
                timeout = timeout.min(TICK.saturating_sub(now - last_tick));
            }
            for (_, active) in self.views.values() {
                let busy = now - *active < CALM_AFTER;
                timeout = timeout.min(if busy { FRAME_FAST } else { FRAME_CALM });
            }
            let (readable, writable) = if ws.buffered() {
                (true, ws.wants_write())
            } else {
                self.wait(Some(ws), timeout.max(Duration::from_millis(5)))
            };
            // Procesar órdenes de la App antes de comprobar revocación garantiza que `Cmd::Forget`
            // llegue al relé aunque `remote.json` ya se haya sobrescrito al revocar.
            if !self.commands(Some(ws)) || self.stop {
                return;
            }
            if readable || last_check.elapsed() >= TICK {
                if !self.authorized() {
                    return;
                }
                last_check = Instant::now();
            }
            if readable {
                match ws.read() {
                    Ok((msgs, activity)) => {
                        if activity {
                            last_rx = Instant::now();
                        }
                        for m in msgs {
                            if !self.incoming(ws, m) {
                                return;
                            }
                        }
                    },
                    Err(_) => return,
                }
            }
            if writable && ws.flush().is_err() {
                return;
            }
            let now = Instant::now();
            // Lo nuevo de los paneles que se miran.
            let mut out = Vec::new();
            for (phone, (m, active)) in self.views.iter_mut() {
                if let Some(f) = m.frame() {
                    *active = now;
                    out.push((phone.clone(), f));
                }
            }
            for (phone, f) in out {
                if !self.send(ws, Some(&phone), f) {
                    return;
                }
            }
            if now - last_ping >= PING {
                last_ping = now;
                if ws.send_text("ping").is_err() {
                    return;
                }
            }
            if now - last_rx >= DEAD {
                return;
            }
            if !self.peers.is_empty() && now - last_tick >= TICK {
                last_tick = now;
                self.event(Event::Tick);
            }
        }
    }

    fn incoming(&mut self, ws: &mut Ws, m: Msg) -> bool {
        match m {
            Msg::Text(t) => {
                if t == "pong" || t.len() > 8192 {
                    return true;
                }
                let Ok(v) = serde_json::from_str::<Value>(&t) else { return true };
                if v["t"] == "phones" {
                    let before = self.peers.phones();
                    self.peers.update(&v["list"]);
                    self.views.retain(|id, _| self.peers.visible(id));
                    let list = self.peers.phones();
                    if before != list {
                        self.event(Event::Phones(list));
                    }
                }
            },
            Msg::Binary(data) => {
                if data.len() < 8 {
                    return true;
                }
                let Ok(phone) = std::str::from_utf8(&data[..8]) else { return true };
                if !self.peers.is_connected(phone) {
                    return true;
                }
                let phone = phone.to_owned();
                let Some(plain) = self.key.open(TO_HOST, &data[8..]) else { return true };
                let Ok(msg) = serde_json::from_slice::<Value>(&plain) else { return true };
                if !self.peers.accept(&phone, &msg, jiff::Timestamp::now().as_millisecond()) {
                    return true;
                }
                if msg["t"] == "hi" {
                    self.event(Event::Phones(self.peers.phones()));
                }
                if msg["t"] == "more" {
                    // El historial lo da el propio hilo: no hace falta molestar a la App.
                    let have = msg["have"].as_u64().and_then(|v| usize::try_from(v).ok()).unwrap_or(usize::MAX);
                    let reply = self.views.get(&phone).filter(|(m, _)| msg["pane"].as_u64() == Some(m.pane as u64));
                    if let Some(r) = reply.map(|(m, _)| m.older(have)) {
                        return self.send(ws, Some(&phone), r);
                    }
                    return true;
                }
                self.event(Event::Msg { phone, msg });
            },
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn private_windows_settings_and_wake() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("remote.dat");
        let saved = Saved { on: true, key: Some("example".into()), relay: None };
        assert!(!load_from(&file).unwrap().on);
        save_to(&file, &saved).unwrap();
        assert!(!std::fs::read(&file).unwrap().windows(7).any(|s| s == b"example"));
        assert_eq!(load_from(&file).unwrap().key, saved.key);
        std::fs::write(&file, b"{}").unwrap();
        assert!(load_from(&file).is_err());
        let (tx, rx) = wake_pair().unwrap();
        tx.send(&[1]).unwrap();
        let _ = ffi::win32::remote::wait(&rx, None, Duration::from_secs(2));
        rx.set_nonblocking(true).unwrap();
        assert_eq!(rx.recv(&mut [0u8; 1]).unwrap(), 1);
    }

    #[test]
    fn pairing_link_carries_the_key_after_the_hash() {
        let k = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        assert_eq!(
            pair_url("https://r.example.dev", &k),
            "https://r.example.dev/#AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
        );
    }

    #[test]
    fn revoked_links_invalidate_already_queued_events() {
        let link = Arc::new(());
        let pending = Pending { link: Arc::downgrade(&link), event: Event::Tick };
        drop(link);
        assert!(pending.current().is_none());
    }

    #[test]
    #[cfg(unix)]
    fn private_atomic_settings_only() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("remote.json");
        let saved = Saved { on: true, key: Some("example".into()), relay: None };
        assert!(!load_from(&file).unwrap().on);
        save_to(&file, &saved).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(load_from(&file).unwrap().key, saved.key);
        let other = dir.path().join("alias");
        symlink(&file, &other).unwrap();
        assert!(load_from(&other).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_from(&file).is_err());
        save_to(&file, &Saved::default()).unwrap();
        let disabled = load_from(&file).unwrap();
        assert!(!disabled.on && disabled.key.is_none());
        assert!(save_to(&file.join("bad"), &saved).is_err());
    }
}
