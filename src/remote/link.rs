//! Relay connection: a minimal WebSocket client (RFC 6455) over TCP or system TLS, plus
//! end-to-end encryption with the phone.
//!
//! The WebSocket opens in blocking mode (TLS and HTTP handshake) and then switches to
//! non-blocking: the `remote` thread uses `poll` to wait for incoming data or App commands,
//! staying completely asleep while idle.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::{compiler_fence, Ordering};
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64};
use base64::Engine;
use sha2::{Digest, Sha256};

/// Direction and domain tag used as AEAD associated data: prevents the relay from reflecting
/// a sender's own messages back or mixing push notifications with WebSocket frames.
pub const TO_PHONE: &[u8] = b"h";
pub const TO_HOST: &[u8] = b"p";
pub const TO_PUSH: &[u8] = b"n";

const CONNECT_WAIT: Duration = Duration::from_secs(8);
/// Maximum accepted message size (phone commands are small).
const MAX_MESSAGE: usize = 1 << 20;
const MAX_PENDING: usize = 8 << 20;
const MAX_HEADERS: usize = 16 << 10;

// ───────────────────────── Encryption ─────────────────────────

/// Shared key between host and phones (32 random bytes, embedded in the QR code).
#[derive(Clone)]
pub struct Key {
    raw: [u8; 32],
}

impl Drop for Key {
    fn drop(&mut self) {
        self.raw.fill(0);
        std::hint::black_box(&self.raw);
        compiler_fence(Ordering::SeqCst);
    }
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

    /// Relay room ID: a hash of the key, so anyone without the key cannot locate the room.
    pub fn room(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"midterm-remote/room");
        h.update(self.raw);
        B64.encode(&h.finalize()[..16])
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new_from_slice(&self.raw).expect("32 bytes")
    }

    /// `[12-byte nonce][AES-256-GCM ciphertext + tag]`. Returns `None` if OS randomness fails:
    /// reusing a nonce under the same key would allow forging messages.
    pub fn seal(&self, dir: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).ok()?;
        let ct = self.cipher().encrypt(&Nonce::from(nonce), Payload { msg: plain, aad: dir }).ok()?;
        let mut out = Vec::with_capacity(12 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Some(out)
    }

    pub fn open(&self, dir: &[u8], data: &[u8]) -> Option<Vec<u8>> {
        if data.len() < 12 + 16 {
            return None;
        }
        let nonce = Nonce::try_from(&data[..12]).ok()?;
        self.cipher().decrypt(&nonce, Payload { msg: &data[12..], aad: dir }).ok()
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
    // After the handshake or hitting the per-turn read cap, bytes may already be buffered.
    buffered: bool,
    /// Partially received fragmented message: opcode (1 text, 2 binary) and accumulated bytes.
    partial: Option<(u8, Vec<u8>)>,
    closed_with: Option<u16>,
}

/// Parsed components of an `http(s)://` or `ws(s)://` URL.
#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(url: &str) -> Option<Url> {
    if !url.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'#')) {
        return None;
    }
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
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => (h, p.parse().ok()?),
        _ => (authority, if tls { 443 } else { 80 }),
    };
    let host = host.to_ascii_lowercase();
    if port == 0
        || host.len() > 253
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || (!tls && !matches!(host.as_str(), "127.0.0.1" | "localhost"))
    {
        return None;
    }
    Some(Url { tls, host, port, path: path.to_string() })
}

/// QR links only point to the origin serving the PWA. Plain HTTP is restricted to local dev.
pub fn valid_relay(relay: &str) -> bool {
    (relay.starts_with("https://") || relay.starts_with("http://")) && parse_url(relay).is_some_and(|u| u.path == "/")
}

/// RFC 6455 §4.1. No extensions or subprotocols are requested.
fn valid_upgrade(head: &str, key: &str) -> bool {
    let mut lines = head.lines();
    let mut status = lines.next().unwrap_or_default().split_ascii_whitespace();
    if status.next() != Some("HTTP/1.1") || status.next() != Some("101") {
        return false;
    }
    let mut accept = None;
    let (mut upgrade, mut connection) = (false, false);
    for line in lines.take_while(|line| !line.is_empty()) {
        let Some((name, value)) = line.split_once(':') else { return false };
        let value = value.trim();
        let has = |s: &str| value.split(',').any(|v| v.trim().eq_ignore_ascii_case(s));
        match name.to_ascii_lowercase().as_str() {
            "connection" => connection |= has("upgrade"),
            "upgrade" => upgrade |= has("websocket"),
            "sec-websocket-accept" if accept.is_none() => accept = Some(value),
            "sec-websocket-accept" | "sec-websocket-protocol" | "sec-websocket-extensions" => return false,
            _ => {},
        }
    }
    let digest = sha1::Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
    upgrade && connection && accept == Some(STANDARD.encode(digest).as_str())
}

/// Formats a non-upgrade HTTP response from the relay (e.g. `"HTTP 429"` when rate-limited).
fn http_error(head: &[u8]) -> String {
    let code = head.strip_prefix(b"HTTP/1.1 ").and_then(|h| std::str::from_utf8(h.get(..3)?).ok());
    match code {
        Some(code) if code != "101" && code.bytes().all(|b| b.is_ascii_digit()) => format!("HTTP {code}"),
        _ => "WebSocket".into(),
    }
}

impl Ws {
    /// Opens the WebSocket (`url` including path and query) and switches it to non-blocking mode.
    pub fn connect(url: &str) -> io::Result<Ws> {
        let u = parse_url(url).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "URL"))?;
        let addrs: Vec<_> = (u.host.as_str(), u.port).to_socket_addrs()?.take(8).collect();
        if addrs.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "DNS"));
        }
        let deadline = Instant::now() + CONNECT_WAIT;
        let mut last_err = None;
        let mut tcp = None;
        for addr in addrs {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match TcpStream::connect_timeout(&addr, rem) {
                Ok(s) => {
                    tcp = Some(s);
                    break;
                },
                Err(e) => last_err = Some(e),
            }
        }
        let tcp = tcp.ok_or_else(|| last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "connect")))?;
        tcp.set_nodelay(true)?;
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "connect"));
        }
        tcp.set_read_timeout(Some(rem))?;
        tcp.set_write_timeout(Some(rem))?;
        let mut stream = if u.tls {
            let tls = native_tls::TlsConnector::builder()
                .min_protocol_version(Some(native_tls::Protocol::Tlsv12))
                .build()
                .map_err(io::Error::other)?;
            Stream::Tls(Box::new(tls.connect(&u.host, tcp).map_err(io::Error::other)?))
        } else {
            Stream::Plain(tcp)
        };
        let mut key = [0u8; 16];
        getrandom::fill(&mut key).map_err(|_| io::Error::other("RNG"))?;
        let key = STANDARD.encode(key);
        let host = if (u.tls && u.port == 443) || (!u.tls && u.port == 80) {
            u.host.clone()
        } else {
            format!("{}:{}", u.host, u.port)
        };
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: midterm\r\n\r\n",
            u.path,
            key,
        );
        stream.write_all(req.as_bytes())?;
        // Read response headers up to the blank line; anything after belongs to the WebSocket stream.
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        let end = loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "saludo"));
            }
            stream.tcp().set_read_timeout(Some(rem))?;
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            if buf.len() > MAX_HEADERS {
                return Err(io::Error::other("cabecera enorme"));
            }
        };
        if end > MAX_HEADERS || !std::str::from_utf8(&buf[..end]).is_ok_and(|head| valid_upgrade(head, &key)) {
            return Err(io::Error::other(http_error(&buf[..end])));
        }
        stream.tcp().set_read_timeout(None)?;
        stream.tcp().set_write_timeout(None)?;
        stream.tcp().set_nonblocking(true)?;
        let rbuf = buf[end..].to_vec();
        let buffered = !rbuf.is_empty();
        Ok(Ws { stream, rbuf, wbuf: Vec::new(), buffered, partial: None, closed_with: None })
    }

    #[cfg(windows)]
    pub fn tcp(&self) -> &TcpStream {
        self.stream.tcp()
    }

    #[cfg(unix)]
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.stream.tcp().as_fd()
    }

    pub fn wants_write(&self) -> bool {
        !self.wbuf.is_empty()
    }

    pub fn buffered(&self) -> bool {
        self.buffered
    }

    /// Close status code sent by the server, if any.
    pub fn closed_with(&self) -> Option<u16> {
        self.closed_with
    }

    pub fn send_text(&mut self, s: &str) -> io::Result<()> {
        self.send_frame(1, s.as_bytes())
    }

    pub fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        self.send_frame(2, data)
    }

    fn send_frame(&mut self, op: u8, data: &[u8]) -> io::Result<()> {
        if data.len() > MAX_PENDING.saturating_sub(self.wbuf.len() + 14) {
            // A partial screen update would leave subsequent diffs out of sync.
            let _ = self.stream.tcp().shutdown(std::net::Shutdown::Both);
            return Err(io::Error::other("cola de salida llena"));
        }
        self.wbuf.extend_from_slice(&frame(op, data)?);
        self.flush()
    }

    /// Flushes as much pending output as possible. With TLS, after `WouldBlock` the exact same
    /// bytes must be retried, so they stay in the buffer until actually written.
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

    /// Reads available data and returns complete messages along with whether real server traffic
    /// arrived. Returns `Err` if the connection closed.
    pub fn read(&mut self) -> io::Result<(Vec<Msg>, bool)> {
        let mut chunk = [0u8; 16 * 1024];
        let mut used = 0;
        // If the connection ended, process any buffered trailing frames first (usually the close reason).
        let mut end = None;
        while used < 64 * 1024 {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    end = Some(io::ErrorKind::UnexpectedEof.into());
                    break;
                },
                Ok(n) => {
                    used += n;
                    self.rbuf.extend_from_slice(&chunk[..n]);
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
                Err(e) => {
                    end = Some(e);
                    break;
                },
            }
        }
        self.buffered = used >= 64 * 1024;
        let mut out = Vec::new();
        let mut offset = 0;
        while let Some((fin, op, payload, consumed)) = parse_frame(&self.rbuf[offset..])? {
            offset += consumed;
            match op {
                0x8 => {
                    self.closed_with = payload.first_chunk().map(|code| u16::from_be_bytes(*code));
                    return Err(io::ErrorKind::ConnectionAborted.into());
                },
                0x9 if end.is_none() => self.send_frame(0xA, &payload)?,
                0x9 | 0xA => {},
                0x0 => {
                    let Some((_, buf)) = self.partial.as_mut() else { return Err(io::ErrorKind::InvalidData.into()) };
                    if buf.len().saturating_add(payload.len()) > MAX_MESSAGE {
                        return Err(io::Error::other("mensaje enorme"));
                    }
                    buf.extend_from_slice(&payload);
                    if fin {
                        let (kind, data) = self.partial.take().expect("hay mensaje a medias");
                        out.push(message(kind, data)?);
                    }
                },
                1 | 2 if self.partial.is_some() => return Err(io::ErrorKind::InvalidData.into()),
                1 | 2 if !fin => self.partial = Some((op, payload)),
                1 | 2 => out.push(message(op, payload)?),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        if let Some(e) = end {
            return Err(e);
        }
        self.rbuf.drain(..offset);
        self.flush()?;
        Ok((out, used > 0 || offset > 0))
    }

    pub fn close(&mut self) {
        let _ = self.send_frame(0x8, &1000u16.to_be_bytes());
    }
}

fn message(kind: u8, data: Vec<u8>) -> io::Result<Msg> {
    if kind == 1 {
        String::from_utf8(data).map(Msg::Text).map_err(|_| io::ErrorKind::InvalidData.into())
    } else {
        Ok(Msg::Binary(data))
    }
}

/// Encodes a client frame: always masked as required by the protocol.
fn frame(op: u8, payload: &[u8]) -> io::Result<Vec<u8>> {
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
    getrandom::fill(&mut mask).map_err(|_| io::Error::other("RNG"))?;
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    Ok(out)
}

/// A server frame (unmasked): `(fin, opcode, payload, bytes_consumed)`, or `None` when
/// `parse_frame` has not received it in full yet.
type Frame = (bool, u8, Vec<u8>, usize);

fn parse_frame(buf: &[u8]) -> io::Result<Option<Frame>> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let fin = buf[0] & 0x80 != 0;
    let op = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    if masked || buf[0] & 0x70 != 0 || !matches!(op, 0..=2 | 8..=10) || op >= 8 && (!fin || buf[1] > 125) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (len, at) = match buf[1] & 0x7f {
        126 if buf.len() >= 4 => (u16::from_be_bytes([buf[2], buf[3]]) as usize, 4),
        127 if buf.len() >= 10 => (
            u64::from_be_bytes(buf[2..10].try_into().expect("8 bytes"))
                .try_into()
                .map_err(|_| io::ErrorKind::InvalidData)?,
            10,
        ),
        126 | 127 => return Ok(None),
        n => (n as usize, 2),
    };
    if len > MAX_MESSAGE {
        return Err(io::Error::other("trama enorme"));
    }
    if at == 4 && len < 126 || at == 10 && len <= u16::MAX as usize {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if buf.len() < at + len {
        return Ok(None);
    }
    Ok(Some((fin, op, buf[at..at + len].to_vec(), at + len)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            parse_url("https://midterm-remote.x.workers.dev/ws/abc?role=host"),
            Some(Url {
                tls: true,
                host: "midterm-remote.x.workers.dev".into(),
                port: 443,
                path: "/ws/abc?role=host".into()
            })
        );
        assert!(valid_relay("http://127.0.0.1:8787"));
        assert!(valid_relay("http://localhost:8787"));
        assert!(valid_relay("https://my-relay.example:4443"));
        for url in [
            "http://192.168.1.5:8787",
            "http://example.org",
            "https://a.example/path",
            "https://user@example.org",
            "https://example.org?x",
            "https://example.org#k",
            "https://example.org:0",
            "https://x\r\n",
            "https://example.org\\other",
            "wss://example.org",
        ] {
            assert!(!valid_relay(url), "{url}");
        }
        assert_eq!(parse_url("https://My-Relay.Example:4443").map(|u| u.host), Some("my-relay.example".into()));
        assert_eq!(parse_url("wss://h").map(|u| (u.port, u.path)), Some((443, "/".into())));
        assert_eq!(parse_url("ftp://h"), None);
        assert_eq!(parse_url("https://"), None);
    }

    #[test]
    fn upgrade_must_match_the_request() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let head = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n";
        assert!(valid_upgrade(head, key));
        assert!(!valid_upgrade(head, "other"));
        assert!(!valid_upgrade("HTTP/1.1 101 Switching Protocols", key));
        for change in ["Connection", "Upgrade", "101", "Sec-WebSocket-Accept"] {
            assert!(!valid_upgrade(&head.replace(change, "other"), key));
        }
        for extra in ["Sec-WebSocket-Accept", "Sec-WebSocket-Protocol", "Sec-WebSocket-Extensions"] {
            assert!(!valid_upgrade(&format!("{head}{extra}: extra\r\n"), key));
        }
    }

    #[test]
    fn server_frame_rules() {
        for buf in [
            &[0x41, 0][..],
            &[0x83, 0],
            &[0x09, 0],
            &[0x89, 126],
            &[0x81, 126, 0, 1],
            &[0x82, 127, 0, 0, 0, 0, 0, 16, 0, 1],
        ] {
            assert!(parse_frame(buf).is_err());
        }
        assert!(message(1, vec![0xff]).is_err());
    }

    /// The close code must survive even when EOF arrives in the same read; otherwise a replaced
    /// host would reconnect.
    #[test]
    fn the_close_code_survives_the_end_of_the_connection() {
        let ended_after = |frames: &[u8]| {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            // Blocking mode so the read always drains to EOF.
            let stream = Stream::Plain(TcpStream::connect(server.local_addr().unwrap()).unwrap());
            server.accept().unwrap().0.write_all(frames).unwrap();
            let mut ws =
                Ws { stream, rbuf: Vec::new(), wbuf: Vec::new(), buffered: false, partial: None, closed_with: None };
            let error = ws.read().err().map(|e| e.kind());
            (ws.closed_with(), error)
        };
        let close = [0x88, 2, 0x0f, 0xa1];
        assert_eq!(ended_after(&close), (Some(4001), Some(io::ErrorKind::ConnectionAborted)));
        assert_eq!(ended_after(&[&[0x81, 1, b'a', 0x89, 0][..], &close].concat()).0, Some(4001));
        // Without a close reason, or with a truncated one, treat as a plain disconnect.
        for cut in [&[][..], &close[..3], &[0x81, 1, b'a']] {
            assert_eq!(ended_after(cut), (None, Some(io::ErrorKind::UnexpectedEof)));
        }
    }

    #[test]
    fn frames_round_trip() {
        for n in [0usize, 5, 125, 126, 300, 70_000] {
            let data: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let mut f = frame(2, &data).unwrap();
            assert!(parse_frame(&f).is_err()); // Servers never mask frames.
            let offset = f.len() - n - 4;
            let mask: Vec<_> = f.drain(offset..offset + 4).collect();
            f[1] &= 0x7f;
            for (i, byte) in f[offset..].iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
            let (fin, op, payload, used) = parse_frame(&f).unwrap().unwrap();
            assert!(fin);
            assert_eq!(op, 2);
            assert_eq!(payload, data);
            assert_eq!(used, f.len());
            // Incomplete frame yields None.
            assert_eq!(parse_frame(&f[..f.len() - 1]).unwrap(), None);
        }
    }

    #[test]
    fn crypto_round_trip_and_direction() {
        let k = Key::random().unwrap();
        let sealed = k.seal(TO_PHONE, b"hola").unwrap();
        assert_eq!(k.open(TO_PHONE, &sealed).as_deref(), Some(&b"hola"[..]));
        // Phone-bound ciphertext must not decrypt as host-bound or push.
        assert_eq!(k.open(TO_HOST, &sealed), None);
        assert_eq!(k.open(TO_PUSH, &sealed), None);
        let push = k.seal(TO_PUSH, b"aviso").unwrap();
        assert_eq!(k.open(TO_PUSH, &push).as_deref(), Some(&b"aviso"[..]));
        assert_eq!(k.open(TO_PHONE, &push), None);
        assert_eq!(k.open(TO_HOST, &push), None);
        let mut bad = sealed.clone();
        bad[20] ^= 1;
        assert_eq!(k.open(TO_PHONE, &bad), None);
        let k2 = Key::from_b64(&k.b64()).unwrap();
        assert_eq!(k2.room(), k.room());
        assert_eq!(k.room().len(), 22);
    }

    /// Matches `crypto.js` on the phone (room ID derived from the key).
    #[test]
    fn room_matches_the_phone() {
        let k = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        assert_eq!(k.room(), ROOM_OF_0_TO_31);
    }

    /// Computed in the browser (WebCrypto, `crypto.js`) using key `0..31`.
    const ROOM_OF_0_TO_31: &str = "miHtJthUSvysc1B0wH3Jcg";

    /// A message sealed by `crypto.js` on the phone decrypts here.
    #[test]
    fn opens_what_the_phone_seals() {
        let k = Key::from_b64("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
        let sealed = B64.decode("ArPpohJX9Y6ukrnVpird0RVdRVBB6p9liAUzqeMJ0uwHENNmPUw40Rt_C2DjlaY").unwrap();
        let plain = k.open(TO_HOST, &sealed).unwrap();
        assert_eq!(String::from_utf8(plain).unwrap(), r#"{"t":"hi","x":"ñ"}"#);
    }
}
