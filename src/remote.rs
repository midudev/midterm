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
use peers::{Check, Peers};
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
/// Espera antes del primer reintento. Se dobla con cada fallo, hasta medio minuto.
const RETRY: Duration = Duration::from_millis(500);
/// Una conexión que dura menos cuenta como otro fallo. Si no, un relé que acepta y corta (o que
/// limita) recibiría dos conexiones por segundo sin fin.
const STABLE: Duration = Duration::from_secs(60);
/// Cada cuánto mira si otra instancia ha soltado el control remoto. Al principio, más a menudo: con
/// un código nuevo, el hilo anterior tarda un momento en irse.
const LOCK_EVERY: Duration = Duration::from_secs(10);
/// Lo que puede fallar la lectura de `remote.json` sin cortar a los móviles.
const UNREADABLE: Duration = Duration::from_secs(10);
/// Código con que el relé cierra la conexión de un equipo cuando otro entra en su sala.
const REPLACED: u16 = 4001;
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
    /// Lo tiene otra instancia con este mismo perfil. En cuanto lo suelte, entra esta.
    Busy,
    /// Otro equipo ha entrado con esta clave. No se vuelve a intentar solo: los dos se echarían
    /// uno al otro sin parar.
    Replaced,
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
    /// `remote.json` no es de fiar: permisos abiertos, un enlace, o contenido que no se entiende.
    BadFile,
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
        let host = Host {
            notify: Box::new(move |event| {
                let _ = proxy.send_event(UserEvent::Remote(Box::new(Pending { link: link.clone(), event })));
            }),
            access: Box::new(|key| access(load(), key)),
            unreadable: UNREADABLE,
            lock: Box::new(|| crate::os::profile_lock("remote.lock")),
            retry: RETRY,
        };
        let link = Arc::downgrade(&lifetime);
        std::thread::Builder::new().name("remote".into()).spawn(move || run(host, k, url, rx, wake_rx, link)).ok()?;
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

    /// Ya no hay conexión que mantener: el Mac puede volver a dormirse.
    pub fn release_awake(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(mut c) = self.awake.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.cmd(Cmd::Stop);
        self.release_awake();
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

/// Lo que el hilo necesita de fuera (en las pruebas, otra cosa).
struct Host {
    notify: Box<dyn Fn(Event) + Send>,
    access: Box<dyn Fn(&Key) -> Access + Send>,
    unreadable: Duration,
    /// Un solo control remoto por perfil: el relé admite un equipo por sala.
    lock: Box<dyn Fn() -> Option<std::fs::File> + Send>,
    retry: Duration,
}

/// ¿Sigue valiendo la clave, según `remote.json`?
#[derive(Clone, Debug, PartialEq)]
enum Access {
    Granted,
    Revoked,
    BadFile,
    /// El sistema no ha podido leerlo esta vez (sin descriptores libres, un fallo del disco…).
    Unreadable(String),
}

fn access(saved: io::Result<Saved>, key: &Key) -> Access {
    match saved {
        Ok(s) if s.on && s.key.as_deref() == Some(&key.b64()) => Access::Granted,
        Ok(_) => Access::Revoked,
        Err(e) => {
            // Un enlace simbólico, que `O_NOFOLLOW` no abre.
            #[cfg(unix)]
            let link = e.raw_os_error() == Some(libc::ELOOP);
            #[cfg(windows)]
            let link = false;
            let passing = e.raw_os_error().is_some() && e.kind() != io::ErrorKind::PermissionDenied && !link;
            if passing {
                Access::Unreadable(e.to_string())
            } else {
                Access::BadFile
            }
        },
    }
}

/// Lo que se espera tras `failures` fallos seguidos.
fn retry_after(first: Duration, failures: u32) -> Duration {
    (first * (1 << failures.min(6))).min(first * 60)
}

struct Net {
    link: Weak<()>,
    host: Host,
    key: Key,
    rx: mpsc::Receiver<Cmd>,
    wake: Wake,
    views: HashMap<String, (Mirror, Instant)>,
    peers: Peers,
    /// Desde cuándo no se puede leer `remote.json`.
    unreadable: Option<Instant>,
    stop: bool,
}

fn run(host: Host, key: Key, relay: String, rx: mpsc::Receiver<Cmd>, wake: Wake, link: Weak<()>) {
    let (views, peers) = (HashMap::new(), Peers::default());
    let mut net = Net { link, host, key, rx, wake, views, peers, unreadable: None, stop: false };
    let room = net.key.room();
    let url = format!("{relay}/ws/{room}?role=host");
    // Hasta que termine el hilo.
    let Some(_lock) = net.lock() else { return };
    let mut failures = 0u32;
    while !net.stop {
        if !net.authorized() {
            // Revocado, o sin poder comprobarlo: entonces se vuelve a mirar dentro de un rato.
            failures += 1;
            net.pause(retry_after(net.host.retry, failures));
            continue;
        }
        net.event(Event::Link(LinkState::Connecting));
        match Ws::connect(&url) {
            Ok(mut ws) => {
                let since = Instant::now();
                net.event(Event::Link(LinkState::Online));
                net.session(&mut ws);
                ws.close();
                net.views.clear();
                net.peers.clear();
                net.event(Event::Phones(Vec::new()));
                if ws.closed_with() == Some(REPLACED) {
                    net.event(Event::Link(LinkState::Replaced));
                    break;
                }
                failures = if since.elapsed() >= STABLE { 0 } else { failures + 1 };
                if net.unreadable.is_none() {
                    net.event(Event::Link(match ws.closed_with() {
                        Some(code) => LinkState::Failed(code.to_string()),
                        None => LinkState::Connecting,
                    }));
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
        net.pause(retry_after(net.host.retry, failures));
    }
}

impl Net {
    /// Espera sin conexión, atento a lo que diga la App.
    fn pause(&mut self, wait: Duration) {
        let until = Instant::now() + wait;
        while !self.stop && Instant::now() < until {
            self.wait(None, until - Instant::now());
            self.commands(None);
        }
    }

    /// El turno de esta instancia, o `None` si se acaba antes de que llegue.
    fn lock(&mut self) -> Option<std::fs::File> {
        let mut tries = 0u32;
        while !self.stop {
            if let Some(lock) = self.authorized().then(|| (self.host.lock)()).flatten() {
                return Some(lock);
            }
            if self.stop {
                break;
            }
            tries += 1;
            let settling = tries <= 20;
            if tries == 20 {
                self.event(Event::Link(LinkState::Busy));
            }
            self.pause(if settling { self.host.retry / 5 } else { LOCK_EVERY });
        }
        None
    }

    /// Si otra ventana renueva el código, ninguna instancia debe reconectar con la clave anterior. Un
    /// fallo pasajero al leer el fichero no es una revocación: se perdona un momento y, si sigue, se
    /// corta a los móviles hasta poder comprobarlo.
    fn authorized(&mut self) -> bool {
        let why = match (self.host.access)(&self.key) {
            Access::Granted => {
                self.unreadable = None;
                return true;
            },
            Access::Unreadable(e) => {
                let since = *self.unreadable.get_or_insert_with(Instant::now);
                let forgiven = since.elapsed() < self.host.unreadable;
                if !forgiven {
                    self.event(Event::Link(LinkState::Failed(e)));
                }
                return forgiven;
            },
            Access::Revoked => Event::Revoked,
            Access::BadFile => Event::BadFile,
        };
        self.stop = true;
        self.event(why);
        false
    }

    fn event(&self, e: Event) {
        (self.host.notify)(e);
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
        self.peers.replies(to, &mut msg, |id, reply| ok &= deliver(&self.key, ws, id, reply));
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
                    // Quien ha revocado puede no tener conexión con el relé: que esta lo cuente.
                    if self.stop {
                        let _ = ws.send_text(r#"{"t":"forget"}"#);
                    }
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
                let now = jiff::Timestamp::now().as_millisecond();
                match self.peers.check(&phone, &msg, now) {
                    Check::Accept => {},
                    Check::Ignore => return true,
                    // Sin sesión todavía: la respuesta va atada a su saludo, que es de un solo uso.
                    Check::Clock => {
                        let reply = json!({ "t": "clock", "hello": msg["n"], "now": now });
                        return deliver(&self.key, ws, &phone, &reply);
                    },
                    Check::Gap => {
                        // Obedecer a medias es peor: una orden sin la de antes puede ir a otro panel.
                        let ok = self.send(ws, Some(&phone), json!({ "t": "resync" }));
                        self.peers.end(&phone);
                        self.views.remove(&phone);
                        self.event(Event::Phones(self.peers.phones()));
                        return ok;
                    },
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

/// Cifra un mensaje y se lo manda al móvil `id`. `false` si la conexión ya no vale.
fn deliver(key: &Key, ws: &mut Ws, id: &str, msg: &Value) -> bool {
    let Some(sealed) = key.seal(TO_PHONE, msg.to_string().as_bytes()) else { return true };
    let mut out = Vec::with_capacity(8 + sealed.len());
    out.extend_from_slice(id.as_bytes());
    out.extend_from_slice(&sealed);
    ws.send_binary(&out).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// Un relé que acepta cada conexión y la cierra con `code`. Devuelve su dirección y cuántas
    /// lleva.
    fn closing_relay(code: u16) -> (String, Arc<AtomicUsize>) {
        use base64::Engine;
        use sha1::Digest;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        std::thread::spawn(move || {
            for mut stream in server.incoming().flatten() {
                let (mut head, mut chunk) = (Vec::new(), [0u8; 1024]);
                while !head.ends_with(b"\r\n\r\n") {
                    let Ok(n @ 1..) = stream.read(&mut chunk) else { break };
                    head.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let Some(key) = head.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")) else { continue };
                seen.fetch_add(1, Ordering::SeqCst);
                let digest = sha1::Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
                let accept = base64::engine::general_purpose::STANDARD.encode(digest);
                let _ = write!(
                    stream,
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                let [hi, lo] = code.to_be_bytes();
                let _ = stream.write_all(&[0x88, 2, hi, lo]);
                let _ = stream.read(&mut chunk);
            }
        });
        (url, count)
    }

    struct Running {
        tx: mpsc::Sender<Cmd>,
        wake: Wake,
        links: Arc<Mutex<Vec<LinkState>>>,
        thread: std::thread::JoinHandle<()>,
    }

    /// El hilo de verdad, con esperas cortas y el cerrojo en `lock`.
    fn start(relay: &str, lock: &Path) -> Running {
        let (tx, rx) = mpsc::channel();
        #[cfg(unix)]
        let (wake, wake_rx) = Wake::pair().unwrap();
        #[cfg(windows)]
        let (wake, wake_rx) = wake_pair().unwrap();
        wake_rx.set_nonblocking(true).unwrap();
        let links = Arc::new(Mutex::new(Vec::new()));
        let (log, lock, relay) = (links.clone(), lock.to_owned(), relay.to_owned());
        let host = Host {
            notify: Box::new(move |e| {
                if let Event::Link(state) = e {
                    log.lock().unwrap().push(state);
                }
            }),
            access: Box::new(|_| Access::Granted),
            unreadable: Duration::ZERO,
            lock: Box::new(move || crate::os::lock_file(&lock)),
            retry: Duration::from_millis(20),
        };
        let key = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        let thread = std::thread::spawn(move || {
            let life = Arc::new(());
            run(host, key, relay, rx, wake_rx, Arc::downgrade(&life));
        });
        Running { tx, wake, links, thread }
    }

    impl Running {
        fn until(&self, state: &LinkState) {
            let limit = Instant::now() + Duration::from_secs(10);
            while !self.links.lock().unwrap().contains(state) {
                assert!(Instant::now() < limit, "{:?}", self.links.lock().unwrap());
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn stop(self) {
            let _ = self.tx.send(Cmd::Stop);
            #[cfg(unix)]
            let _ = (&self.wake).write(&[1]);
            #[cfg(windows)]
            let _ = self.wake.send(&[1]);
            self.thread.join().unwrap();
        }
    }

    #[test]
    fn a_host_replaced_by_another_computer_does_not_fight_back() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, count) = closing_relay(REPLACED);
        let host = start(&relay, &dir.path().join("remote.lock"));
        // El hilo termina solo, tras una única conexión, y suelta el cerrojo.
        host.thread.join().unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(host.links.lock().unwrap().last(), Some(&LinkState::Replaced));
        assert!(crate::os::lock_file(&dir.path().join("remote.lock")).is_some());
    }

    #[test]
    fn a_relay_that_accepts_and_closes_is_retried_ever_more_slowly() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, count) = closing_relay(1008);
        let host = start(&relay, &dir.path().join("remote.lock"));
        host.until(&LinkState::Failed("1008".into()));
        // Con 20 ms de base las esperas son 40, 80, 160, 320, 640… A 20 ms fijos serían unas 40.
        std::thread::sleep(Duration::from_millis(900));
        let n = count.load(Ordering::SeqCst);
        host.stop();
        assert!((2..=6).contains(&n), "{n} conexiones");
        assert_eq!(retry_after(RETRY, 1), Duration::from_secs(1));
        assert_eq!(retry_after(RETRY, 50), Duration::from_secs(30));
    }

    #[test]
    fn a_failed_read_is_not_a_revocation() {
        let key = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        let saved = |on: bool, key: &str| Ok(Saved { on, key: Some(key.into()), relay: None });
        assert_eq!(access(saved(true, &key.b64()), &key), Access::Granted);
        assert_eq!(access(saved(false, &key.b64()), &key), Access::Revoked);
        assert_eq!(access(saved(true, "otra"), &key), Access::Revoked);
        assert_eq!(access(Ok(Saved::default()), &key), Access::Revoked);
        assert_eq!(access(Err(io::ErrorKind::PermissionDenied.into()), &key), Access::BadFile);
        assert_eq!(access(Err(serde_json::from_str::<Saved>("{").err().unwrap().into()), &key), Access::BadFile);
        // EIO y EMFILE (los dos números valen en macOS y Linux).
        #[cfg(unix)]
        for errno in [5, 24] {
            assert!(matches!(access(Err(io::Error::from_raw_os_error(errno)), &key), Access::Unreadable(_)));
        }

        // El hilo: aguanta el fallo un momento, corta si sigue y vuelve cuando se puede leer.
        let reads = Arc::new(Mutex::new(vec![Access::Granted]));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        #[cfg(unix)]
        let (_wake, wake_rx) = Wake::pair().unwrap();
        #[cfg(windows)]
        let (_wake, wake_rx) = wake_pair().unwrap();
        let (now, log) = (reads.clone(), events.clone());
        let host = Host {
            notify: Box::new(move |e| log.lock().unwrap().push(format!("{e:?}"))),
            access: Box::new(move |_| now.lock().unwrap()[0].clone()),
            unreadable: Duration::from_millis(40),
            lock: Box::new(|| None),
            retry: Duration::from_millis(1),
        };
        let (views, peers) = (HashMap::new(), Peers::default());
        let mut net =
            Net { link: Weak::new(), host, key, rx, wake: wake_rx, views, peers, unreadable: None, stop: false };
        let fail = || reads.lock().unwrap()[0] = Access::Unreadable("os error 24".into());
        fail();
        assert!(net.authorized() && events.lock().unwrap().is_empty());
        std::thread::sleep(Duration::from_millis(50));
        assert!(!net.authorized() && !net.stop);
        assert!(events.lock().unwrap()[0].contains("os error 24"));
        // Leerlo otra vez empieza la cuenta de cero.
        reads.lock().unwrap()[0] = Access::Granted;
        assert!(net.authorized());
        fail();
        assert!(net.authorized());
        reads.lock().unwrap()[0] = Access::Revoked;
        assert!(!net.authorized() && net.stop);
        assert_eq!(events.lock().unwrap().last().map(String::as_str), Some("Revoked"));
        drop(tx);
    }

    #[test]
    fn a_second_instance_waits_its_turn_without_connecting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote.lock");
        let (relay, count) = closing_relay(REPLACED);
        let first = crate::os::lock_file(&path).unwrap();
        let host = start(&relay, &path);
        host.until(&LinkState::Busy);
        assert_eq!(count.load(Ordering::SeqCst), 0);
        // Con el control remoto en otra instancia, apagarlo aquí sigue siendo inmediato.
        host.stop();
        drop(first);
        // Libre (el hilo anterior acaba de irse): entra sin anunciar nada.
        let host = start(&relay, &path);
        host.until(&LinkState::Replaced);
        assert!(!host.links.lock().unwrap().contains(&LinkState::Busy));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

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
