//! Herramientas de midterm para los agentes, por MCP (Model Context Protocol).
//!
//! midterm escucha en un socket Unix propio (`midterm-<pid>.sock` en la carpeta temporal de tu
//! usuario) y lo anuncia a cada panel en `MIDTERM_SOCKET`. Los agentes hablan MCP con programas
//! que lanzan ellos (por su entrada y salida), así que `midterm mcp` es el puente: copia los
//! mensajes entre el agente y el socket. Algunos agentes lanzan sus servidores con un entorno
//! mínimo (sin `MIDTERM_SOCKET`): entonces el puente busca entre sus antecesores el proceso de
//! midterm y su socket. Fuera de midterm contesta él mismo, sin herramientas, para que
//! registrarlo en el agente no estorbe en otros terminales.
//!
//! Solo se aceptan procesos de tu usuario que desciendan de la shell de un panel: así además se
//! sabe desde qué panel llama cada agente («el navegador de mi pestaña»).
//!
//! Este módulo es el protocolo (JSON-RPC por líneas) y el socket; lo que hace cada herramienta
//! lo decide la App en el hilo principal (`app/mcpglue.rs`), que contesta por `Reply`.

use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use winit::event_loop::EventLoopProxy;

use crate::pane::UserEvent;

/// Variable con la ruta del socket, en el entorno de cada panel.
pub const ENV: &str = "MIDTERM_SOCKET";
/// Versiones del protocolo que entendemos (la última, si el cliente pide otra).
const PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
/// Lo más que espera una herramienta a la App (un `await` que no acaba, la App colgada…).
const WAIT: Duration = Duration::from_secs(60);
/// Lo más que espera `browser_navigate` a que cargue la página.
const LOAD_WAIT: Duration = Duration::from_secs(15);

static SOCKET: OnceLock<PathBuf> = OnceLock::new();

/// La ruta del socket, si se ha podido abrir.
pub fn socket_path() -> Option<&'static Path> {
    SOCKET.get().map(PathBuf::as_path)
}

/// Lo que devuelve una herramienta: su contenido (texto, imágenes) o un error para el agente.
pub type Outcome = Result<Vec<Value>, String>;

/// Una llamada a una herramienta, para el hilo principal.
pub struct Call {
    /// El proceso que llama y sus antecesores, del más cercano al más lejano: el panel cuya shell
    /// esté entre ellos es el suyo.
    pub chain: Vec<u32>,
    pub tool: String,
    pub args: Value,
    pub reply: Reply,
}

/// Por donde contesta la App, una vez (desde el hilo principal o desde un bloque de WebKit).
#[derive(Clone)]
pub struct Reply(mpsc::Sender<Outcome>);

impl Reply {
    pub fn send(&self, r: Outcome) {
        let _ = self.0.send(r);
    }
}

/// Contenido de texto.
pub fn text(s: impl Into<String>) -> Value {
    json!({ "type": "text", "text": s.into() })
}

/// Una imagen PNG.
pub fn png(data: &[u8]) -> Value {
    json!({ "type": "image", "data": base64(data), "mimeType": "image/png" })
}

// ───────────────────────── Herramientas ─────────────────────────

const INSTRUCTIONS: &str = "You are running inside midterm, a terminal for working with coding agents. \
Other panes of the same window may hold dev servers, test watchers or a built-in browser (WebKit) \
showing the app. Use list_panes to see them and read_pane to read a pane's recent commands and \
output (for example the errors of `npm run dev`). To check a web UI, use the browser_* tools on \
midterm's browser (browser_navigate opens one beside you if needed) instead of launching another \
browser: browser_snapshot for the page structure, browser_screenshot to see it, browser_console for \
its logs and errors, browser_eval to run JavaScript in it.";

fn tools() -> Value {
    let pane = json!({ "type": "integer", "description": "Pane id from list_panes." });
    let browser = json!({
        "type": "integer",
        "description": "Browser pane id from list_panes. Default: the browser in your own tab, or the only one open."
    });
    let ro = json!({ "readOnlyHint": true, "openWorldHint": false });
    json!([
        {
            "name": "list_panes",
            "description": "List midterm's panes in every window and tab: terminals (folder, running command, agent) and browsers (URL, title). Marks the pane you are running in.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": ro,
        },
        {
            "name": "read_pane",
            "description": "Read what a terminal pane shows. By default returns its last commands as blocks (command, exit code, duration, output); a command still running (a dev server, a watcher) shows its output so far. Full-screen programs and shells without midterm's integration return the screen text instead.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": pane,
                    "blocks": { "type": "integer", "description": "How many recent command blocks to return (default 3, max 30)." },
                    "lines": { "type": "integer", "description": "Instead of blocks, return the last N lines of the terminal (screen and scrollback, max 3000)." },
                },
                "required": ["pane"],
            },
            "annotations": ro,
        },
        {
            "name": "browser_navigate",
            "description": "Load a URL in midterm's browser, or reload it, and wait for the page to load (up to 15 s). With no browser in your tab, opens one beside you without taking the user's focus. Use it after changing code to see the result.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Address to load (`localhost:3000` and `:3000` work). Omit to reload." },
                    "pane": browser,
                },
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true },
        },
        {
            "name": "browser_snapshot",
            "description": "Text outline of the page in midterm's browser: URL, title, load errors and the visible content (headings, text, links, buttons, form fields, images) indented by structure. Cheaper than a screenshot for checking content.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": browser,
                    "selector": { "type": "string", "description": "CSS selector of the element to describe (default: the whole page)." },
                    "html": { "type": "boolean", "description": "Return the element's HTML instead of the outline." },
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_screenshot",
            "description": "PNG of the visible part of the page in midterm's browser, at CSS pixel size. The browser pane must be on screen.",
            "inputSchema": { "type": "object", "properties": { "pane": browser } },
            "annotations": ro,
        },
        {
            "name": "browser_console",
            "description": "Console messages of the page in midterm's browser (console.log/info/warn/error/debug, uncaught errors, unhandled promise rejections, resources that failed to load), oldest first, with a line at each page load.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": browser,
                    "clear": { "type": "boolean", "description": "Empty the list after reading it, to see only new messages next time." },
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_eval",
            "description": "Run JavaScript in the page in midterm's browser and return the result as JSON (DOM elements as their HTML). Pass an expression (`document.title`) or a function body with `return`; `await` works in both. Use it to click, type or read state.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": { "type": "string", "description": "Expression or function body." },
                    "pane": browser,
                },
                "required": ["script"],
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
        },
    ])
}

// ───────────────────────── JSON-RPC ─────────────────────────

/// Atiende un mensaje del cliente. `call` ejecuta una herramienta; `inside`: estamos dentro de
/// midterm (fuera no hay herramientas). `None` si no lleva respuesta (notificaciones).
fn handle(msg: &Value, inside: bool, call: impl FnOnce(&str, Value) -> Outcome) -> Option<Value> {
    let id = msg.get("id").filter(|id| !id.is_null())?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = PROTOCOLS.iter().find(|v| **v == asked).unwrap_or(&PROTOCOLS[PROTOCOLS.len() - 1]);
            let mut r = json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "midterm", "version": env!("CARGO_PKG_VERSION") },
            });
            if inside {
                r["instructions"] = INSTRUCTIONS.into();
            }
            r
        },
        "ping" => json!({}),
        "tools/list" => json!({ "tools": if inside { tools() } else { json!([]) } }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let out = if inside { call(name, args) } else { Err(outside()) };
            match out {
                Ok(content) => json!({ "content": content, "isError": false }),
                Err(e) => json!({ "content": [text(e)], "isError": true }),
            }
        },
        _ => {
            let error = json!({ "code": -32601, "message": format!("Method not found: {method}") });
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
        },
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn outside() -> String {
    "This agent is not running inside a midterm pane.".into()
}

fn parse_error() -> Value {
    json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } })
}

// ───────────────────────── El socket (dentro de midterm) ─────────────────────────

/// Abre el socket y atiende a los agentes en otros hilos. Sin socket (no se puede crear), los
/// paneles no llevan `MIDTERM_SOCKET` y el resto sigue igual.
pub fn start(proxy: EventLoopProxy<UserEvent>) {
    let dir = temp_dir();
    clean_stale(&dir);
    let path = socket_of(&dir, std::process::id());
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else { return };
    // La carpeta ya es solo tuya; por si acaso. Quien se cuele antes lo para `peer`.
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let _ = SOCKET.set(path);
    let spawned = std::thread::Builder::new().name("mcp".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let proxy = proxy.clone();
            let _ = std::thread::Builder::new().name("mcp-conn".into()).spawn(move || serve(stream, proxy));
        }
    });
    if spawned.is_err() {
        cleanup();
    }
}

/// La carpeta temporal de tu usuario (la de `TMPDIR`), preguntada al sistema: así la app y el
/// puente dan con la misma aunque a uno le falte la variable.
fn temp_dir() -> PathBuf {
    let mut buf = [0u8; 1024];
    // SAFETY: `confstr` escribe como mucho `len` bytes, con el nulo final.
    let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr().cast(), buf.len()) };
    match n {
        1..=1024 => PathBuf::from(String::from_utf8_lossy(&buf[..n - 1]).into_owned()),
        _ => std::env::temp_dir(),
    }
}

fn socket_of(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("midterm-{pid}.sock"))
}

/// El socket de la midterm en la que corre este proceso: el de `MIDTERM_SOCKET` o, si el agente
/// no ha pasado la variable, el de su antecesor que sea midterm.
fn find_socket() -> Option<UnixStream> {
    if let Some(s) = std::env::var_os(ENV).and_then(|p| UnixStream::connect(p).ok()) {
        return Some(s);
    }
    let dir = temp_dir();
    ancestors(std::process::id()).into_iter().skip(1).find_map(|pid| UnixStream::connect(socket_of(&dir, pid)).ok())
}

/// Borra el socket (al salir).
pub fn cleanup() {
    if let Some(p) = socket_path() {
        let _ = std::fs::remove_file(p);
    }
}

/// Sockets de midterms que ya no existen (se cerraron sin `cleanup`: un fallo, `kill`).
fn clean_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.strip_prefix("midterm-")?.strip_suffix(".sock")?.parse::<i32>().ok())
        else {
            continue;
        };
        // SAFETY: `kill` con la señal 0 solo comprueba si el proceso existe.
        let dead = unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if dead {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Atiende una conexión (un agente) hasta que la cierra. Cada herramienta va en su hilo: los
/// agentes piden varias a la vez y una captura no tiene por qué esperar a otra.
fn serve(stream: UnixStream, proxy: EventLoopProxy<UserEvent>) {
    let Some(pid) = peer(&stream) else { return };
    let chain = Arc::new(ancestors(pid));
    let Ok(read) = stream.try_clone() else { return };
    let out = Arc::new(Mutex::new(stream));
    let write = |out: &Mutex<UnixStream>, v: &Value| {
        if let Ok(mut s) = out.lock() {
            let _ = writeln!(s, "{v}");
        }
    };
    for line in BufReader::new(read).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            write(&out, &parse_error());
            continue;
        };
        if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
            if let Some(r) = handle(&msg, true, |_, _| unreachable!()) {
                write(&out, &r);
            }
            continue;
        }
        let (out, chain, proxy) = (out.clone(), chain.clone(), proxy.clone());
        let _ = std::thread::Builder::new().name("mcp-call".into()).spawn(move || {
            if let Some(r) = handle(&msg, true, |tool, args| run(&proxy, &chain, tool, args)) {
                write(&out, &r);
            }
        });
    }
}

/// Pide la herramienta a la App y espera su respuesta.
fn ask(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], tool: &str, args: Value) -> Outcome {
    let (tx, rx) = mpsc::channel();
    let call = Call { chain: chain.to_vec(), tool: tool.to_string(), args, reply: Reply(tx) };
    proxy.send_event(UserEvent::Mcp(Box::new(call))).map_err(|_| "midterm is closing.".to_string())?;
    rx.recv_timeout(WAIT).map_err(|_| "midterm did not answer in time.".to_string())?
}

fn run(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], tool: &str, args: Value) -> Outcome {
    if tool != "browser_navigate" {
        return ask(proxy, chain, tool, args);
    }
    // La App empieza la carga y dice en qué panel; aquí se espera a que termine (sin ocupar el
    // hilo principal) preguntando por su estado.
    let started = ask(proxy, chain, tool, args)?;
    let pane = started.first().and_then(|v| v["pane"].as_u64()).ok_or("No browser pane.")?;
    let since = Instant::now();
    std::thread::sleep(Duration::from_millis(300));
    loop {
        let state = ask(proxy, chain, "_browser_state", json!({ "pane": pane }))?;
        let state = state.into_iter().next().unwrap_or_default();
        let busy = state["busy"].as_bool().unwrap_or(false);
        if !busy || since.elapsed() >= LOAD_WAIT {
            return Ok(vec![text(navigate_report(pane, &state, busy))]);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn navigate_report(pane: u64, state: &Value, busy: bool) -> String {
    let url = state["url"].as_str().unwrap_or("");
    if let Some(e) = state["error"].as_str() {
        return format!("Browser pane {pane} could not load {url}: {e}");
    }
    if state["shown"].as_bool() == Some(false) && state["created"].as_bool() == Some(false) {
        return format!("Browser pane {pane} will load {url} when it is on screen (its tab is not active).");
    }
    let title = state["title"].as_str().map(|t| format!(" — \"{t}\"")).unwrap_or_default();
    if busy {
        return format!("Browser pane {pane} is still loading {url}{title} after {} s.", LOAD_WAIT.as_secs());
    }
    format!("Loaded {url}{title} in browser pane {pane}.")
}

/// El pid de quien se conecta, si es de tu usuario.
fn peer(s: &UnixStream) -> Option<u32> {
    let fd = s.as_raw_fd();
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: un socket abierto y variables donde escribir.
    if unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } != 0 || uid != unsafe { libc::getuid() } {
        return None;
    }
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `LOCAL_PEERPID` escribe un `pid_t`.
    let r = unsafe {
        libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&mut pid as *mut libc::pid_t).cast(), &mut len)
    };
    (r == 0 && pid > 0).then_some(pid as u32)
}

/// El proceso y sus antecesores, hasta `launchd`.
fn ancestors(pid: u32) -> Vec<u32> {
    let mut out = vec![pid];
    let mut p = pid;
    while out.len() < 64 {
        match parent(p) {
            Some(pp) if pp > 1 && !out.contains(&pp) => {
                out.push(pp);
                p = pp;
            },
            _ => break,
        }
    }
    out
}

fn parent(pid: u32) -> Option<u32> {
    // SAFETY: `proc_pidinfo` escribe como mucho `size` bytes en `info`.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let r = libc::proc_pidinfo(pid as i32, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size);
        (r == size).then_some(info.pbi_ppid)
    }
}

// ───────────────────────── El puente (`midterm mcp`) ─────────────────────────

/// `midterm mcp`: lo lanza el agente como servidor MCP. Dentro de midterm copia los mensajes
/// entre el agente y el socket; fuera, contesta él mismo sin herramientas. Devuelve el código de
/// salida.
pub fn bridge() -> i32 {
    let Some(sock) = find_socket() else {
        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let r = match serde_json::from_str::<Value>(&line) {
                Ok(msg) => handle(&msg, false, |_, _| Err(outside())),
                Err(_) => Some(parse_error()),
            };
            if let Some(r) = r {
                if writeln!(stdout, "{r}").and_then(|_| stdout.flush()).is_err() {
                    break;
                }
            }
        }
        return 0;
    };
    let Ok(mut to_sock) = sock.try_clone() else { return 1 };
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut to_sock);
        let _ = to_sock.shutdown(std::net::Shutdown::Write);
    });
    // Línea a línea, vaciando en cada una: el agente espera cada respuesta entera.
    let mut stdout = std::io::stdout();
    let mut reader = BufReader::new(sock);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return 0,
            Ok(_) => {
                if stdout.write_all(&buf).and_then(|_| stdout.flush()).is_err() {
                    return 0;
                }
            },
        }
    }
}

// ───────────────────────── Utilidades ─────────────────────────

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

/// Lo último de `s` que cabe en `max` caracteres, empezando en una línea entera, con una nota de
/// lo que se ha quitado delante.
pub fn tail(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let start = s.char_indices().rev().nth(max - 1).map_or(0, |(i, _)| i);
    let start = s[start..].find('\n').map_or(start, |n| start + n + 1);
    let omitted = s[..start].lines().count();
    format!("[… {omitted} earlier lines omitted]\n{}", &s[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"Lee ficheros"), "TGVlIGZpY2hlcm9z");
        assert_eq!(base64(&[0xff, 0xfe, 0x00, 0x01]), "//4AAQ==");
    }

    #[test]
    fn tail_keeps_whole_lines_from_the_end() {
        assert_eq!(tail("a\nb\nc", 10), "a\nb\nc");
        let t = tail("uno\ndos\ntres\ncuatro", 9);
        assert_eq!(t, "[… 3 earlier lines omitted]\ncuatro");
        // Sin saltos de línea, corta donde caiga (y no a mitad de un carácter).
        assert_eq!(tail("ñññññ", 3), "[… 1 earlier lines omitted]\nñññ");
    }

    #[test]
    fn handshake_and_tools() {
        let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } });
        let r = handle(&init, true, |_, _| unreachable!()).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert!(r["result"]["instructions"].is_string());
        // Una versión que no conocemos: la última.
        let init = json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "2099-01-01" } });
        let r = handle(&init, true, |_, _| unreachable!()).unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOLS[PROTOCOLS.len() - 1]);
        // Las notificaciones no llevan respuesta.
        assert!(handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), true, |_, _| unreachable!()).is_none());

        let list = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" });
        let r = handle(&list, true, |_, _| unreachable!()).unwrap();
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"read_pane") && names.contains(&"browser_screenshot"));
        // Fuera de midterm, sin herramientas ni instrucciones.
        let r = handle(&list, false, |_, _| unreachable!()).unwrap();
        assert_eq!(r["result"]["tools"], json!([]));

        let call = json!({ "jsonrpc": "2.0", "id": "x", "method": "tools/call", "params": { "name": "list_panes" } });
        let r = handle(&call, true, |name, args| {
            assert_eq!((name, args), ("list_panes", json!({})));
            Ok(vec![text("hola")])
        })
        .unwrap();
        assert_eq!(r["id"], "x");
        assert_eq!(r["result"]["content"][0]["text"], "hola");
        let r = handle(&call, true, |_, _| Err("mal".into())).unwrap();
        assert_eq!(r["result"]["isError"], true);

        let r = handle(&json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }), true, |_, _| unreachable!()).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn ancestors_reach_this_process() {
        let me = std::process::id();
        let chain = ancestors(me);
        assert_eq!(chain[0], me);
        // SAFETY: getppid no falla.
        assert_eq!(chain.get(1).copied(), Some(unsafe { libc::getppid() } as u32));
    }
}
