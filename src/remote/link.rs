//! La conexión con el relé: un cliente WebSocket mínimo (RFC 6455) sobre TCP o el TLS del
//! sistema, y el cifrado de punta a punta con el móvil.
//!
//! El WebSocket se abre en modo bloqueante (TLS y saludo HTTP) y después pasa a no bloqueante:
//! el hilo de `remote` espera con `poll` a que lleguen datos o a que la App le pida algo, sin
//! despertarse para nada mientras no pasa nada.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use sha2::{Digest, Sha256};

/// Dirección de cada mensaje, como dato asociado del cifrado: el relé no puede devolverle a uno
/// lo que él mismo mandó.
pub const TO_PHONE: &[u8] = b"h";
pub const TO_HOST: &[u8] = b"p";

const CONNECT_WAIT: Duration = Duration::from_secs(8);
/// Lo más que se acepta de un mensaje (las órdenes del móvil son pequeñas).
const MAX_MESSAGE: usize = 1 << 20;

// ───────────────────────── Cifrado ─────────────────────────

/// La clave que comparten tu Mac y tus móviles (32 bytes aleatorios, en el QR).
#[derive(Clone)]
pub struct Key {
    raw: [u8; 32],
}

impl Key {
    pub fn random() -> Option<Key> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).ok()?;
        Some(Key { raw })
    }

    pub fn from_b64(s: &str) -> Option<Key> {
        let v = B64.decode(s.trim()).ok()?;
        Some(Key { raw: v.try_into().ok()? })
    }

    pub fn b64(&self) -> String {
        B64.encode(self.raw)
    }

    /// La sala del relé: un resumen de la clave, así quien no la tiene no sabe dónde está.
    pub fn room(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"midterm-remote/room");
        h.update(self.raw);
        B64.encode(&h.finalize()[..16])
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new_from_slice(&self.raw).expect("32 bytes")
    }

    /// [12 bytes de nonce][AES-256-GCM con su etiqueta]. `None` si el sistema no da números
    /// aleatorios: repetir un nonce con la misma clave permitiría falsificar mensajes.
    pub fn seal(&self, dir: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).ok()?;
        let ct = self.cipher().encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad: dir }).ok()?;
        let mut out = Vec::with_capacity(12 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Some(out)
    }

    pub fn open(&self, dir: &[u8], data: &[u8]) -> Option<Vec<u8>> {
        if data.len() < 12 + 16 {
            return None;
        }
        self.cipher().decrypt(Nonce::from_slice(&data[..12]), Payload { msg: &data[12..], aad: dir }).ok()
    }
}

pub fn b64(data: &[u8]) -> String {
    B64.encode(data)
}

// ───────────────────────── WebSocket ─────────────────────────

enum Stream {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Msg {
    Text(String),
    Binary(Vec<u8>),
}

pub struct Ws {
    stream: Stream,
    rbuf: Vec<u8>,
    wbuf: Vec<u8>,
    /// Mensaje troceado a medio recibir: su tipo (1 texto, 2 binario) y lo que va llegando.
    partial: Option<(u8, Vec<u8>)>,
}

/// Lo que hace falta de una URL `http(s)://` o `ws(s)://`.
#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(url: &str) -> Option<Url> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://").or_else(|| url.strip_prefix("wss://")) {
        (true, r)
    } else {
        (false, url.strip_prefix("http://").or_else(|| url.strip_prefix("ws://"))?)
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => (h, p.parse().ok()?),
        _ => (authority, if tls { 443 } else { 80 }),
    };
    if host.is_empty() {
        return None;
    }
    Some(Url { tls, host: host.to_string(), port, path: path.to_string() })
}

impl Ws {
    /// Abre el WebSocket (`url` con su ruta y consulta) y lo deja sin bloquear.
    pub fn connect(url: &str) -> io::Result<Ws> {
        let u = parse_url(url).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "URL"))?;
        let addr = (u.host.as_str(), u.port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "DNS"))?;
        let tcp = TcpStream::connect_timeout(&addr, CONNECT_WAIT)?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(CONNECT_WAIT))?;
        tcp.set_write_timeout(Some(CONNECT_WAIT))?;
        let mut stream = if u.tls {
            let tls = native_tls::TlsConnector::new().map_err(io::Error::other)?;
            Stream::Tls(Box::new(tls.connect(&u.host, tcp).map_err(io::Error::other)?))
        } else {
            Stream::Plain(tcp)
        };
        let mut key = [0u8; 16];
        let _ = getrandom::fill(&mut key);
        let host = if (u.tls && u.port == 443) || (!u.tls && u.port == 80) {
            u.host.clone()
        } else {
            format!("{}:{}", u.host, u.port)
        };
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: midterm\r\n\r\n",
            u.path,
            base64::engine::general_purpose::STANDARD.encode(key),
        );
        stream.write_all(req.as_bytes())?;
        // La respuesta, hasta la línea en blanco; lo que venga detrás ya es del WebSocket.
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        let end = loop {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            if buf.len() > 16 * 1024 {
                return Err(io::Error::other("cabecera enorme"));
            }
        };
        let head = String::from_utf8_lossy(&buf[..end]);
        let status = head.lines().next().unwrap_or_default();
        if !status.split_whitespace().nth(1).is_some_and(|c| c == "101") {
            return Err(io::Error::other(format!("el relé contesta {status:?}")));
        }
        stream.tcp().set_nonblocking(true)?;
        Ok(Ws { stream, rbuf: buf[end..].to_vec(), wbuf: Vec::new(), partial: None })
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.stream.tcp().as_fd()
    }

    pub fn wants_write(&self) -> bool {
        !self.wbuf.is_empty()
    }

    pub fn send_text(&mut self, s: &str) -> io::Result<()> {
        self.wbuf.extend_from_slice(&frame(1, s.as_bytes()));
        self.flush()
    }

    pub fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        self.wbuf.extend_from_slice(&frame(2, data));
        self.flush()
    }

    /// Escribe lo pendiente que quepa. Con TLS, tras un `WouldBlock` hay que repetir los mismos
    /// bytes: por eso no se quitan del búfer hasta que se escriben.
    pub fn flush(&mut self) -> io::Result<()> {
        while !self.wbuf.is_empty() {
            match self.stream.write(&self.wbuf) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.wbuf.drain(..n);
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Lee todo lo que haya llegado y devuelve los mensajes completos. `Err` si se ha cerrado.
    pub fn read(&mut self) -> io::Result<Vec<Msg>> {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.rbuf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
                Err(e) => return Err(e),
            }
        }
        let mut out = Vec::new();
        while let Some((fin, op, payload, used)) = parse_frame(&self.rbuf)? {
            self.rbuf.drain(..used);
            match op {
                0x8 => return Err(io::ErrorKind::ConnectionAborted.into()),
                0x9 => {
                    self.wbuf.extend_from_slice(&frame(0xA, &payload));
                },
                0xA => {},
                0x0 => {
                    let Some((_, buf)) = self.partial.as_mut() else { continue };
                    buf.extend_from_slice(&payload);
                    if buf.len() > MAX_MESSAGE {
                        return Err(io::Error::other("mensaje enorme"));
                    }
                    if fin {
                        let (kind, data) = self.partial.take().expect("hay mensaje a medias");
                        out.push(message(kind, data));
                    }
                },
                1 | 2 if !fin => self.partial = Some((op, payload)),
                1 | 2 => out.push(message(op, payload)),
                _ => {},
            }
        }
        self.flush()?;
        Ok(out)
    }

    pub fn close(&mut self) {
        self.wbuf.extend_from_slice(&frame(0x8, &1000u16.to_be_bytes()));
        let _ = self.flush();
    }
}

fn message(kind: u8, data: Vec<u8>) -> Msg {
    if kind == 1 {
        Msg::Text(String::from_utf8_lossy(&data).into_owned())
    } else {
        Msg::Binary(data)
    }
}

/// Una trama del cliente: siempre enmascarada (lo pide el protocolo).
fn frame(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | op);
    let n = payload.len();
    if n < 126 {
        out.push(0x80 | n as u8);
    } else if n <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    let mut mask = [0u8; 4];
    let _ = getrandom::fill(&mut mask);
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// Una trama del servidor (sin máscara): `(fin, opcode, datos, bytes usados)`, o `None` si aún
/// no ha llegado entera.
/// Un frame entero: (fin, opcode, carga, bytes que ocupa).
type Frame = (bool, u8, Vec<u8>, usize);

fn parse_frame(buf: &[u8]) -> io::Result<Option<Frame>> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let fin = buf[0] & 0x80 != 0;
    let op = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let (len, mut at) = match buf[1] & 0x7f {
        126 if buf.len() >= 4 => (u16::from_be_bytes([buf[2], buf[3]]) as usize, 4),
        127 if buf.len() >= 10 => (u64::from_be_bytes(buf[2..10].try_into().expect("8 bytes")) as usize, 10),
        126 | 127 => return Ok(None),
        n => (n as usize, 2),
    };
    if len > MAX_MESSAGE {
        return Err(io::Error::other("trama enorme"));
    }
    let mask = if masked {
        if buf.len() < at + 4 {
            return Ok(None);
        }
        let m = [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
        at += 4;
        Some(m)
    } else {
        None
    };
    if buf.len() < at + len {
        return Ok(None);
    }
    let mut payload = buf[at..at + len].to_vec();
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Ok(Some((fin, op, payload, at + len)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            parse_url("https://midterm-remote.x.workers.dev/ws/abc?role=host"),
            Some(Url { tls: true, host: "midterm-remote.x.workers.dev".into(), port: 443, path: "/ws/abc?role=host".into() })
        );
        assert_eq!(
            parse_url("http://192.168.1.5:8787/ws/a"),
            Some(Url { tls: false, host: "192.168.1.5".into(), port: 8787, path: "/ws/a".into() })
        );
        assert_eq!(parse_url("wss://h").map(|u| (u.port, u.path)), Some((443, "/".into())));
        assert_eq!(parse_url("ftp://h"), None);
        assert_eq!(parse_url("https://"), None);
    }

    #[test]
    fn frames_round_trip() {
        for n in [0usize, 5, 125, 126, 300, 70_000] {
            let data: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let f = frame(2, &data);
            let (fin, op, payload, used) = parse_frame(&f).unwrap().unwrap();
            assert!(fin);
            assert_eq!(op, 2);
            assert_eq!(payload, data);
            assert_eq!(used, f.len());
            // A medias no sale nada.
            assert_eq!(parse_frame(&f[..f.len() - 1]).unwrap(), None);
        }
    }

    #[test]
    fn crypto_round_trip_and_direction() {
        let k = Key::random().unwrap();
        let sealed = k.seal(TO_PHONE, b"hola").unwrap();
        assert_eq!(k.open(TO_PHONE, &sealed).as_deref(), Some(&b"hola"[..]));
        // Lo que va al móvil no vale como si viniera de él.
        assert_eq!(k.open(TO_HOST, &sealed), None);
        let mut bad = sealed.clone();
        bad[20] ^= 1;
        assert_eq!(k.open(TO_PHONE, &bad), None);
        let k2 = Key::from_b64(&k.b64()).unwrap();
        assert_eq!(k2.room(), k.room());
        assert_eq!(k.room().len(), 22);
    }

    /// El mismo cálculo que `crypto.js` en el móvil (la sala sale de la clave).
    #[test]
    fn room_matches_the_phone() {
        let k = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        assert_eq!(k.room(), ROOM_OF_0_TO_31);
    }

    /// Calculado en el navegador (WebCrypto, `crypto.js`) con la clave 0..31.
    const ROOM_OF_0_TO_31: &str = "miHtJthUSvysc1B0wH3Jcg";

    /// Un mensaje cifrado por `crypto.js` en el móvil se abre aquí.
    #[test]
    fn opens_what_the_phone_seals() {
        let k = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        let sealed = B64.decode("ArPpohJX9Y6ukrnVpird0RVdRVBB6p9liAUzqeMJ0uwHENNmPUw40Rt_C2DjlaY").unwrap();
        let plain = k.open(TO_HOST, &sealed).unwrap();
        assert_eq!(String::from_utf8(plain).unwrap(), r#"{"t":"hi","x":"ñ"}"#);
    }
}
