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
pub mod screen;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use serde_json::{json, Value};
use winit::event_loop::EventLoopProxy;

use crate::pane::UserEvent;
use link::{Key, Msg, Ws, TO_HOST, TO_PHONE};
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
const FRESH_MS: i64 = 120_000;

// ───────────────────────── Lo que se guarda ─────────────────────────

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct Saved {
    pub key: Option<String>,
    #[serde(default)]
    pub on: bool,
    pub relay: Option<String>,
}

fn saved_path() -> PathBuf {
    crate::config::data_dir().join("remote.json")
}

pub fn load() -> Saved {
    std::fs::read_to_string(saved_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(s: &Saved) {
    use std::os::unix::fs::OpenOptionsExt;
    let path = saved_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // La clave da acceso a tus terminales: solo la lee tu usuario.
    let tmp = path.with_extension("json.tmp");
    let ok = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(serde_json::to_string_pretty(s).unwrap_or_default().as_bytes()));
    if ok.is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn relay_url(saved: &Saved) -> String {
    std::env::var("MIDTERM_REMOTE_RELAY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| saved.relay.clone())
        .unwrap_or_else(|| DEFAULT_RELAY.to_string())
        .trim_end_matches('/')
        .to_string()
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
    Link(LinkState),
    Phones(Vec<Phone>),
    /// Una orden de un móvil, ya descifrada y comprobada.
    Msg { phone: String, msg: Value },
    /// Un móvil se ha ido: lo que miraba ya no hace falta.
    Gone(String),
    /// Mientras hay móviles: buen momento para mandarles el estado de las sesiones.
    Tick,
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
    tx: mpsc::Sender<Cmd>,
    wake: UnixStream,
    pub key: Key,
    pub relay: String,
    pub link: LinkState,
    pub phones: Vec<Phone>,
    /// El estado de las sesiones que tienen los móviles (para no repetirlo).
    pub sent_state: String,
    /// `caffeinate`: el Mac no se duerme solo mientras esté activo.
    awake: Option<std::process::Child>,
}

impl Remote {
    pub fn start(proxy: EventLoopProxy<UserEvent>, key: Key, relay: String) -> Option<Remote> {
        let (tx, rx) = mpsc::channel();
        let (wake, wake_rx) = UnixStream::pair().ok()?;
        wake.set_nonblocking(true).ok()?;
        wake_rx.set_nonblocking(true).ok()?;
        let (k, url) = (key.clone(), relay.clone());
        std::thread::Builder::new().name("remote".into()).spawn(move || run(proxy, k, url, rx, wake_rx)).ok()?;
        let awake = std::process::Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok();
        Some(Remote {
            tx,
            wake,
            key,
            relay,
            link: LinkState::Connecting,
            phones: Vec::new(),
            sent_state: String::new(),
            awake,
        })
    }

    fn cmd(&self, c: Cmd) {
        if self.tx.send(c).is_ok() {
            let _ = (&self.wake).write(&[1]);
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
        if let Some(mut c) = self.awake.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// El nombre del Mac («MacBook Pro de …»), para el móvil.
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
    proxy: EventLoopProxy<UserEvent>,
    key: Key,
    rx: mpsc::Receiver<Cmd>,
    wake: UnixStream,
    views: HashMap<String, (Mirror, Instant)>,
    phones: Vec<Phone>,
    seen: HashMap<String, i64>,
    stop: bool,
}

fn run(proxy: EventLoopProxy<UserEvent>, key: Key, relay: String, rx: mpsc::Receiver<Cmd>, wake: UnixStream) {
    let mut net =
        Net { proxy, key, rx, wake, views: HashMap::new(), phones: Vec::new(), seen: HashMap::new(), stop: false };
    let room = net.key.room();
    let url = format!("{relay}/ws/{room}?role=host");
    let mut failures = 0u32;
    while !net.stop {
        net.event(Event::Link(LinkState::Connecting));
        match Ws::connect(&url) {
            Ok(mut ws) => {
                failures = 0;
                net.event(Event::Link(LinkState::Online));
                net.session(&mut ws);
                ws.close();
                net.views.clear();
                if !net.phones.is_empty() {
                    net.phones.clear();
                    net.event(Event::Phones(Vec::new()));
                }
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
    fn event(&self, e: Event) {
        let _ = self.proxy.send_event(UserEvent::Remote(Box::new(e)));
    }

    /// Espera a que llegue algo del relé o de la App, como mucho `timeout`. Devuelve si el
    /// relé tiene algo que leer.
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
    fn commands(&mut self, mut ws: Option<&mut Ws>) {
        while let Ok(c) = self.rx.try_recv() {
            match c {
                Cmd::Stop => self.stop = true,
                Cmd::Send { to, msg } => {
                    if let Some(ws) = ws.as_deref_mut() {
                        self.send(ws, to.as_deref(), &msg);
                    }
                },
                Cmd::Push { msg, topic } => {
                    if let Some((ws, sealed)) =
                        ws.as_deref_mut().zip(self.key.seal(TO_PHONE, msg.to_string().as_bytes()))
                    {
                        let m = json!({ "t": "push", "data": link::b64(&sealed), "topic": topic });
                        let _ = ws.send_text(&m.to_string());
                    }
                },
                Cmd::View { phone, mut mirror } => {
                    if let Some(ws) = ws.as_deref_mut() {
                        if let Some(f) = mirror.frame() {
                            self.send(ws, Some(&phone), &f);
                        }
                    }
                    self.views.insert(phone, (*mirror, Instant::now()));
                },
                Cmd::Unview { phone } => {
                    self.views.remove(&phone);
                },
                Cmd::Forget => {
                    if let Some(ws) = ws.as_deref_mut() {
                        let _ = ws.send_text(r#"{"t":"forget"}"#);
                    }
                },
            }
        }
    }

    fn send(&self, ws: &mut Ws, to: Option<&str>, msg: &Value) {
        let Some(sealed) = self.key.seal(TO_PHONE, msg.to_string().as_bytes()) else { return };
        let mut out = Vec::with_capacity(8 + sealed.len());
        let to = to.unwrap_or("********");
        let mut id = [b'*'; 8];
        for (d, s) in id.iter_mut().zip(to.bytes()) {
            *d = s;
        }
        out.extend_from_slice(&id);
        out.extend_from_slice(&sealed);
        let _ = ws.send_binary(&out);
    }

    fn session(&mut self, ws: &mut Ws) {
        let mut last_rx = Instant::now();
        let mut last_ping = Instant::now();
        let mut last_tick = Instant::now();
        loop {
            let now = Instant::now();
            // Cuánto dormir: deprisa si un móvil mira un panel que se mueve; si no, lo justo
            // para el latido y las sesiones.
            let mut timeout = PING.saturating_sub(now - last_ping);
            if !self.phones.is_empty() {
                timeout = timeout.min(TICK.saturating_sub(now - last_tick));
            }
            for (_, active) in self.views.values() {
                let busy = now - *active < CALM_AFTER;
                timeout = timeout.min(if busy { FRAME_FAST } else { FRAME_CALM });
            }
            let (readable, writable) = self.wait(Some(ws), timeout.max(Duration::from_millis(5)));
            self.commands(Some(ws));
            if self.stop {
                return;
            }
            if readable {
                match ws.read() {
                    Ok(msgs) => {
                        last_rx = Instant::now();
                        for m in msgs {
                            self.incoming(ws, m);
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
                self.send(ws, Some(&phone), &f);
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
            if !self.phones.is_empty() && now - last_tick >= TICK {
                last_tick = now;
                self.event(Event::Tick);
            }
        }
    }

    fn incoming(&mut self, ws: &mut Ws, m: Msg) {
        match m {
            Msg::Text(t) => {
                if t == "pong" {
                    return;
                }
                let Ok(v) = serde_json::from_str::<Value>(&t) else { return };
                if v["t"] == "phones" {
                    let list: Vec<Phone> = v["list"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|p| {
                                    Some(Phone {
                                        id: p["id"].as_str()?.to_string(),
                                        name: p["name"].as_str().unwrap_or_default().to_string(),
                                        visible: p["visible"].as_bool().unwrap_or(true),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    for gone in self.phones.iter().filter(|p| !list.iter().any(|q| q.id == p.id)) {
                        self.views.remove(&gone.id);
                        self.event(Event::Gone(gone.id.clone()));
                    }
                    self.phones = list.clone();
                    self.event(Event::Phones(list));
                }
            },
            Msg::Binary(data) => {
                if data.len() < 8 {
                    return;
                }
                let phone = String::from_utf8_lossy(&data[..8]).into_owned();
                let Some(plain) = self.key.open(TO_HOST, &data[8..]) else { return };
                let Ok(msg) = serde_json::from_slice::<Value>(&plain) else { return };
                if !self.fresh(&msg) {
                    return;
                }
                if msg["t"] == "more" {
                    // El historial lo da el propio hilo: no hace falta molestar a la App.
                    let have = msg["have"].as_u64().unwrap_or(0) as usize;
                    let reply = self.views.get(&phone).filter(|(m, _)| msg["pane"].as_u64() == Some(m.pane as u64));
                    if let Some(r) = reply.map(|(m, _)| m.older(have)) {
                        self.send(ws, Some(&phone), &r);
                    }
                    return;
                }
                self.event(Event::Msg { phone, msg });
            },
        }
    }

    /// Cada orden del móvil lleva su hora y un identificador: si es vieja o repetida, fuera.
    fn fresh(&mut self, msg: &Value) -> bool {
        let now = chrono::Utc::now().timestamp_millis();
        let (Some(ts), Some(n)) = (msg["ts"].as_i64(), msg["n"].as_str()) else { return false };
        if (now - ts).abs() > FRESH_MS || self.seen.contains_key(n) {
            return false;
        }
        self.seen.retain(|_, t| now - *t <= 2 * FRESH_MS);
        self.seen.insert(n.to_string(), ts);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_link_carries_the_key_after_the_hash() {
        let k = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        assert_eq!(
            pair_url("https://r.example.dev", &k),
            "https://r.example.dev/#AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
        );
    }
}
