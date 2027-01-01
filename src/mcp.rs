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

#[cfg(windows)]
use ffi::win32::ipc::{self, Pipe as Connection};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, BufWriter, Write};
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream as Connection};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};
use winit::event_loop::EventLoopProxy;

use crate::pane::UserEvent;

/// Variable con la ruta del socket, en el entorno de cada panel.
pub const ENV: &str = "MIDTERM_SOCKET";
/// Versiones del protocolo que entendemos (la última, si el cliente pide otra).
const PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
/// Lo más que espera una herramienta a la App (un `await` que no acaba, la App colgada…).
const WAIT: Duration = Duration::from_secs(60);
/// Lo más que espera `browser_navigate` a que cargue la página (y una acción a la que provoca).
const LOAD_WAIT: Duration = Duration::from_secs(15);
/// Lo que se espera a ver empezar una carga pedida (o una que la página dice haber empezado).
const START_WAIT: Duration = Duration::from_millis(300);
/// Tras una acción de la que no se sabe si carga otra página: lo que se espera a verlo (y, como
/// mucho, a que acaben las peticiones que ha empezado).
const SETTLE: Duration = Duration::from_millis(120);
/// Tras una que no ha empezado a cargar nada: un momento para los errores y peticiones que lance
/// justo después. En pruebas con dobles en memoria no hace falta esperar.
const QUIET: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 30 });
/// Cada cuánto se pregunta por el estado del navegador mientras se espera.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 25 });
/// `browser_wait`: plazo por defecto y máximo (ms), y cada cuánto se comprueba como poco y como
/// mucho (según lo que cueste: ver `check_interval`).
const WAIT_DEFAULT_MS: u64 = 5_000;
const WAIT_MAX_MS: u64 = 30_000;
const CHECK_MIN: Duration = Duration::from_millis(50);
const CHECK_MAX: Duration = Duration::from_secs(1);
/// Lo que se espera, como mucho, a las peticiones que lanza una acción (o una página nueva) antes
/// de describir cómo ha quedado.
const REQUEST_WAIT: Duration = Duration::from_millis(1500);
/// Lo que espera una acción, por defecto, a que su elemento esté listo (ms).
const ACT_WAIT_MS: u64 = 3_000;
/// Lo más que añade una acción de lo que se ve después: los controles de una página nueva o lo
/// cambiado (caracteres).
pub const LIST_MAX: usize = 2_400;
const DIFF_MAX: usize = 1_500;
const ERROR_MAX: usize = 1_000;
/// Límite común de las lecturas explícitas de texto (`max_chars`).
pub const TEXT_MAX: usize = 60_000;
/// Pasos de `browser_batch`.
const BATCH_MAX: usize = 20;
/// Marca de los errores de la página que pueden arreglarse esperando (ver `app/mcppage.js`).
const RETRY: &str = "\u{2}";
/// Marca de los que ya no van a arreglarse: la página lleva un rato sin cambiar.
const GAVE_UP: &str = "\u{3}";

static SOCKET: OnceLock<PathBuf> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);

/// El permiso se comprueba por mensaje, también en las conexiones que estaban
/// abiertas al desactivar MCP. Al volver a activarlo se reutiliza el listener.
pub fn set_enabled(enabled: bool, proxy: &EventLoopProxy<UserEvent>) {
    ENABLED.store(enabled, Ordering::Release);
    if enabled && SOCKET.get().is_none() {
        start(proxy.clone());
    }
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

/// La ruta del socket, si se ha podido abrir.
pub fn socket_path() -> Option<&'static Path> {
    SOCKET.get().filter(|_| enabled()).map(PathBuf::as_path)
}

/// Lo que devuelve una herramienta: su contenido (texto, imágenes) o un error para el agente.
pub type Outcome = Result<Vec<Value>, String>;

/// Los agentes que comparten un navegador tienen referencias comunes y vistas previas independientes.
pub struct Client {
    pub id: u64,
    /// El proceso que llama y sus antecesores, del más cercano al más lejano: el panel cuya shell
    /// esté entre ellos es el suyo.
    pub chain: Vec<u32>,
    reads: Mutex<VecDeque<(usize, Log, u64)>>,
    terminals: Mutex<VecDeque<(TerminalKey, TerminalRead)>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Log {
    Console,
    Errors,
    Network,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TerminalView {
    Screen(Option<i32>),
    Lines(i32),
    Commands(usize),
}

type TerminalKey = (usize, TerminalView, usize);

enum TerminalRead {
    Lines(Arc<[u64]>),
    Command(CommandMark),
}

/// Último comando visto. Compara la salida antes de acortarla: la nota de líneas omitidas
/// avanza con el registro y no forma parte de lo que ha escrito el proceso.
#[derive(Clone, Copy)]
pub struct CommandMark {
    pub id: u64,
    command: u64,
    status: u64,
    bytes: usize,
    output: u64,
}

impl CommandMark {
    pub fn new(id: u64, command: &str, status: &str, output: &str) -> Self {
        let status = if status.starts_with("running for ") { "running" } else { status };
        Self {
            id,
            command: fingerprint(command),
            status: fingerprint(status),
            bytes: output.len(),
            output: fingerprint(output),
        }
    }

    pub fn same_status(&self, other: Self) -> bool {
        self.status == other.status
    }

    /// Si el proceso completó una línea a medias, se devuelve entera. Un redibujado,
    /// el recorte del historial o un comando distinto invalidan la comparación.
    pub fn appended<'a>(&self, now: Self, output: &'a str) -> Option<&'a str> {
        if self.id != now.id || self.command != now.command || self.bytes > now.bytes {
            return None;
        }
        if self.bytes == now.bytes {
            return (self.output == now.output).then_some("");
        }
        let prefix = output.get(..self.bytes)?;
        if fingerprint(prefix) != self.output {
            return None;
        }
        let added = &output[self.bytes..];
        Some(added.strip_prefix('\n').unwrap_or_else(|| &output[prefix.rfind('\n').map_or(0, |i| i + 1)..]))
    }
}

fn fingerprint(s: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    s.hash(&mut hash);
    hash.finish()
}

impl Client {
    pub(crate) fn new(id: u64, chain: Vec<u32>) -> Self {
        Self { id, chain, reads: Mutex::default(), terminals: Mutex::default() }
    }

    /// Una lectura filtrada no consume el historial completo ni el de otros agentes. Solo
    /// guardamos contadores, nunca los mensajes, y olvidamos los paneles menos recientes.
    pub fn previous_read(&self, pane: usize, log: Log, mark: u64) -> Option<u64> {
        let mut reads = self.reads.lock().ok()?;
        let i = reads.iter().position(|&(p, l, _)| p == pane && l == log);
        let last = i.and_then(|i| reads.remove(i)).map(|(_, _, last)| last);
        reads.push_front((pane, log, mark));
        reads.truncate(32);
        last.filter(|&last| last <= mark)
    }

    fn remember_terminal(&self, key: TerminalKey, read: TerminalRead) -> Option<TerminalRead> {
        let mut reads = self.terminals.lock().ok()?;
        let last = reads.iter().position(|(k, _)| *k == key).and_then(|i| reads.remove(i));
        reads.push_front((key, read));
        reads.truncate(8);
        last.map(|(_, r)| r)
    }

    pub fn remember_command(&self, key: TerminalKey, command: CommandMark, changes: bool) -> Option<CommandMark> {
        match self.remember_terminal(key, TerminalRead::Command(command)) {
            Some(TerminalRead::Command(old)) if changes => Some(old),
            _ => None,
        }
    }

    /// Sin integración de shell solo hay líneas. El límite se aplica a la diferencia
    /// para que un desplazamiento de la ventana no repita toda la salida.
    pub fn terminal_text(&self, key: TerminalKey, text: &str, changes: bool) -> String {
        let screen = matches!(key.1, TerminalView::Screen(_));
        let now: Arc<[u64]> =
            if screen { Arc::from([fingerprint(text)]) } else { text.lines().map(fingerprint).collect() };
        let last = self.remember_terminal(key, TerminalRead::Lines(now.clone()));
        let Some(TerminalRead::Lines(old)) = last.filter(|_| changes) else { return tail(text, key.2) };
        if old == now {
            return "No changes.".into();
        }
        if screen || now.is_empty() || old.is_empty() {
            return tail(text, key.2);
        }
        // Al pedir las últimas N líneas, la ventana avanza cada vez que llega una nueva.
        let overlap = (1..=old.len().min(now.len() - 1)).rev().find(|&n| old.ends_with(&now[..n])).unwrap_or(0);
        let start = text.split_inclusive('\n').take(overlap).map(str::len).sum::<usize>();
        tail(&text[start..], key.2)
    }
}

/// Una llamada a una herramienta, para el hilo principal.
pub struct Call {
    pub client: Arc<Client>,
    pub tool: String,
    pub args: Value,
    pub reply: Reply,
    request: Arc<Request>,
}

impl Call {
    pub fn cancelled(&self) -> bool {
        self.request.cancelled()
    }
}

/// Las capturas cruzan el canal como bytes. Codificarlas en base64 corresponde al hilo
/// de la herramienta, fuera del hilo principal donde WebKit entrega la imagen.
enum Answer {
    Content(Outcome),
    Screenshot(Result<Vec<u8>, String>),
}

impl Answer {
    fn content(self) -> Outcome {
        match self {
            Self::Content(r) => r,
            Self::Screenshot(r) => r.map(|data| vec![png(&data)]),
        }
    }
}

/// Por donde contesta la App, una vez (desde el hilo principal o desde un bloque de WebKit).
#[derive(Clone)]
pub struct Reply(Arc<mpsc::Sender<Answer>>);

impl Reply {
    pub fn send(&self, r: Outcome) {
        let _ = self.0.send(Answer::Content(r));
    }

    pub fn screenshot(&self, image: Result<Vec<u8>, String>) {
        let _ = self.0.send(Answer::Screenshot(image));
    }
}

/// Una llamada MCP puede generar varios mensajes a la App (sondeos, reintentos, lotes).
/// Cancelarla despierta al hilo que está esperando y evita enviar los siguientes. Una
/// referencia débil deja que se cierre el canal si la vista descarta su callback.
struct Request {
    waiting: Mutex<Option<Weak<mpsc::Sender<Answer>>>>,
}

impl Request {
    fn new() -> Self {
        Self { waiting: Mutex::new(Some(Weak::new())) }
    }

    fn cancelled(&self) -> bool {
        self.waiting.lock().map_or(true, |r| r.is_none())
    }

    fn channel(&self) -> Result<(Reply, mpsc::Receiver<Answer>), String> {
        let (tx, rx) = mpsc::channel();
        let reply = Reply(Arc::new(tx));
        let mut current = self.waiting.lock().map_err(|_| "Cancelled.")?;
        *current.as_mut().ok_or("Cancelled.")? = Arc::downgrade(&reply.0);
        Ok((reply, rx))
    }

    fn cancel(&self) {
        if let Ok(mut current) = self.waiting.lock() {
            if let Some(tx) = current.take().and_then(|w| w.upgrade()) {
                let _ = tx.send(Answer::Content(Err("Cancelled.".into())));
            }
        }
    }
}

/// Contenido de texto.
pub fn text(s: impl Into<String>) -> Value {
    let mut v = json!({ "type": "text" });
    v["text"] = Value::String(s.into());
    v
}

/// Una imagen PNG.
fn png(data: &[u8]) -> Value {
    let mut v = json!({ "type": "image", "mimeType": "image/png" });
    v["data"] = Value::String(base64(data));
    v
}

// ───────────────────────── Herramientas ─────────────────────────

const INSTRUCTIONS: &str = "Check UI in midterm's browser. pane ID defaults to your tab's browser or the only one. \
Target by ref (@e3), text (label, exact first) or CSS selector. Refs expire on removal/navigation. \
Actions wait and report changes. snapshot:false skips summaries. Chain steps with browser_batch. \
Debug with browser_console and browser_network.";

const INSTRUCTIONS_NO_BROWSER: &str = "Use list_panes and read_pane to inspect midterm terminals.";

fn instructions() -> &'static str {
    if crate::web::AVAILABLE {
        INSTRUCTIONS
    } else {
        INSTRUCTIONS_NO_BROWSER
    }
}

/// Las herramientas: sin navegador integrado, solo las de los paneles.
fn tools() -> Value {
    let mut all = all_tools();
    if !crate::web::AVAILABLE {
        if let Some(list) = all.as_array_mut() {
            list.retain(|t| !t["name"].as_str().is_some_and(|n| n.starts_with("browser_")));
        }
    }
    all
}

fn all_tools() -> Value {
    let pane = json!({ "type": "integer", "description": "ID from list_panes." });
    // Los argumentos comunes se explican una vez en INSTRUCTIONS. Los límites numéricos
    // se publican en el propio esquema y coinciden con los que aplica el servidor.
    let browser = json!({ "type": "integer" });
    let target = json!({ "type": "string" });
    let ready = json!({ "type": "integer", "default": ACT_WAIT_MS });
    let snapshot = json!({ "type": "boolean" });
    let max_chars = json!({ "type": "integer", "maximum": TEXT_MAX });
    let clear = json!({ "type": "boolean", "description": "Clear after reading." });
    let changes = json!({ "type": "boolean", "description": "New since last matching read." });
    let ro = json!({ "readOnlyHint": true, "openWorldHint": false });
    // Cargar una página es añadir. Pulsar, escribir (`submit`) o enviar teclas puede borrar o
    // comprar algo con las sesiones del usuario, y un script, cualquier cosa: los clientes deciden
    // con esto si preguntan antes.
    let loads = json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true });
    let acts = json!({ "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true });
    json!([
        {
            "name": "list_panes",
            "description": "List terminals (cwd, command, agent) and browsers (URL, title) across tabs. Marks yours.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": ro,
        },
        {
            "name": "read_pane",
            "description": "Read recent commands, status and output, or screen text for full-screen apps.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_chars": max_chars,
                    "changes": changes,
                    "pane": pane,
                    "blocks": { "type": "integer", "description": "Recent commands (3, max 30)." },
                    "lines": { "type": "integer", "description": "Last lines instead (max 3000)." },
                },
                "required": ["pane"],
            },
            "annotations": ro,
        },
        {
            "name": "browser_navigate",
            "description": "Load URL or reload. Opens a pane in your tab if needed. Waits for data and lists controls with refs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Omit to reload. Accepts :3000." },
                    "snapshot": snapshot,
                    "pane": browser,
                },
            },
            "annotations": loads,
        },
        {
            "name": "browser_snapshot",
            "description": "Visible outline with refs, states and links. Includes open shadow DOM and same-origin frames.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_chars": max_chars,
                    "filter": { "type": "string", "description": "Matching lines or rows (case-insensitive)." },
                    "offset": { "type": "integer", "description": "Continue from returned offset." },
                    "pane": browser,
                    "interactive": { "type": "boolean", "description": "Controls and headings only." },
                    "changes": changes,
                    "selector": { "type": "string", "description": "CSS or @ref." },
                    "html": { "type": "boolean", "description": "Return HTML instead." },
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_click",
            "description": "Click a target. Reports obstructions and validation errors.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": target,
                    "text": target,
                    "selector": target,
                    "double": { "type": "boolean", "description": "Double-click." },
                    "timeout_ms": ready,
                    "snapshot": snapshot,
                    "pane": browser,
                },
            },
            "annotations": acts,
        },
        {
            "name": "browser_fill",
            "description": "Fill a field, select an option or set a toggle. Supports controlled inputs and contenteditable.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": target,
                    "text": target,
                    "selector": target,
                    "value": { "type": "string", "description": "Text, option value/label or true/false." },
                    "clear": { "type": "boolean", "description": "False appends." },
                    "submit": { "type": "boolean", "description": "Press Enter after filling." },
                    "timeout_ms": ready,
                    "snapshot": snapshot,
                    "pane": browser,
                },
                "required": ["value"],
            },
            "annotations": acts,
        },
        {
            "name": "browser_press",
            "description": "Send a key to a target or current focus.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "E.g. Enter, Shift+Tab, a." },
                    "ref": target,
                    "text": target,
                    "selector": target,
                    "timeout_ms": ready,
                    "snapshot": snapshot,
                    "pane": browser,
                },
                "required": ["key"],
            },
            "annotations": acts,
        },
        {
            "name": "browser_scroll",
            "description": "Reveal target or scroll page/target by direction or position.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": target,
                    "text": target,
                    "selector": target,
                    "direction": { "type": "string", "enum": ["up", "down", "top", "bottom"], "description": "Scroll direction." },
                    "amount": { "type": "integer", "description": "Pixels (default 80% of view)." },
                    "y": { "type": "number", "description": "Absolute Y in px." },
                    "timeout_ms": ready,
                    "snapshot": snapshot,
                    "pane": browser,
                },
            },
            // Solo mueve la vista: ni pulsa ni envía nada.
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
        },
        {
            "name": "browser_wait",
            "description": "Wait for all supplied conditions. Returns changes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS or @ref." },
                    "text": { "type": "string", "description": "Visible text contains." },
                    "url": { "type": "string", "description": "URL contains." },
                    "network_idle": { "type": "boolean", "description": "No requests for 500 ms." },
                    "gone": { "type": "boolean", "description": "Wait for absence." },
                    "timeout_ms": { "type": "integer", "description": "Default 5000, max 30000." },
                    "snapshot": snapshot,
                    "pane": browser,
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_batch",
            "description": "Up to 20 steps. Stops on error. End with snapshot for a custom summary.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "description": "Tool plus its arguments, e.g. [{\"tool\":\"click\",\"text\":\"Save\"}].",
                        "items": {
                            "type": "object",
                            "properties": { "tool": { "type": "string", "enum": ["navigate", "click", "fill", "press", "scroll", "wait", "snapshot"] } },
                            "required": ["tool"],
                        },
                    },
                    "snapshot": snapshot,
                    "pane": browser,
                },
                "required": ["steps"],
            },
            "annotations": acts,
        },
        {
            "name": "browser_screenshot",
            "description": "PNG of viewport or target. Target a single element to save tokens.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": target,
                    "text": target,
                    "selector": target,
                    "scale": { "type": "number", "description": "0.1–1. Default 0.75, targets 1." },
                    "timeout_ms": ready,
                    "pane": browser,
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_console",
            "description": "Read console, script and resource errors, oldest first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_chars": max_chars,
                    "errors_only": { "type": "boolean", "description": "Errors only." },
                    "changes": changes,
                    "pane": browser,
                    "clear": clear,
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_network",
            "description": "Fetch/XHR status, duration and pending requests, oldest first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_chars": max_chars,
                    "pane": browser,
                    "failed_only": { "type": "boolean", "description": "Errors and HTTP 4xx/5xx only." },
                    "changes": changes,
                    "clear": clear,
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_eval",
            "description": "Run page JavaScript. Returns compact JSON or text. Supports await.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": { "type": "string", "description": "Expression or body with return." },
                    "max_chars": max_chars,
                    "pane": browser,
                },
                "required": ["script"],
            },
            "annotations": acts,
        },
    ])
}

// ───────────────────────── JSON-RPC ─────────────────────────

/// Atiende un mensaje del cliente. `call` ejecuta una herramienta; `inside`: estamos dentro de
/// midterm (fuera no hay herramientas). `None` si no lleva respuesta (notificaciones).
fn handle(msg: &Value, inside: bool, call: impl FnOnce(&str, Value) -> Outcome) -> Option<Value> {
    let id = msg.get("id").filter(|id| !id.is_null())?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = &msg["params"];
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
                r["instructions"] = instructions().into();
            }
            r
        },
        "ping" => json!({}),
        "tools/list" => {
            let mut list = json!({});
            list["tools"] = if inside { tools() } else { json!([]) };
            list
        },
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let mut args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let out = if !inside {
                Err(outside())
            } else if !args.is_object() {
                Err("Expected an arguments object.".into())
            } else if name.starts_with('_') {
                Err("Unknown tool.".into())
            } else {
                // Solo el lote puede omitir confirmaciones de pasos individuales.
                if let Some(o) = args.as_object_mut() {
                    o.remove("_batch");
                }
                call(name, args)
            };
            // Mueve el contenido al mensaje sin clonarlo en cada capa de JSON-RPC.
            let mut result = json!({ "isError": out.is_err() });
            result["content"] = Value::Array(out.unwrap_or_else(|e| vec![text(e)]));
            result
        },
        _ => {
            let error = json!({ "code": -32601, "message": format!("Method not found: {method}") });
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
        },
    };
    let mut reply = json!({ "jsonrpc": "2.0", "id": id });
    reply["result"] = result;
    Some(reply)
}

fn outside() -> String {
    "This agent is not running inside a midterm pane.".into()
}

fn parse_error() -> Value {
    json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } })
}

// ───────────────────────── El socket (dentro de midterm) ─────────────────────────

const MAX_MCP_LINE: usize = 2 * 1024 * 1024;
const MAX_MCP_INFLIGHT: usize = 16;
/// Conexiones abiertas a la vez desde un mismo panel (un agente, sus subagentes…), y desde fuera de
/// todos ellos, que no pueden usar nada. Van aparte para que nadie deje sin herramientas a los demás.
/// No se cierran por llevar un rato calladas: un agente puede pasar horas sin pedir nada.
const MAX_PANE_CONNS: usize = 16;
const MAX_OUTSIDE_CONNS: usize = 4;
/// Conexiones recién llegadas, de las que aún no se sabe el panel. Las demás esperan su turno.
const MAX_NEW_CONNS: usize = 16;

/// Cuántas conexiones hay de cada tipo.
static CONNS: Conns = Conns(Mutex::new(BTreeMap::new()));

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    New,
    Outside,
    Pane(u64),
}

struct Conns(Mutex<BTreeMap<Origin, usize>>);

impl Conns {
    /// Un sitio para una conexión de `from`, hasta que se suelta; `None` si no quedan.
    fn take(&'static self, from: Origin) -> Option<Slot> {
        let max = match from {
            Origin::New => MAX_NEW_CONNS,
            Origin::Outside => MAX_OUTSIDE_CONNS,
            Origin::Pane(_) => MAX_PANE_CONNS,
        };
        let mut open = self.0.lock().ok()?;
        let n = open.entry(from).or_default();
        (*n < max).then(|| {
            *n += 1;
            Slot(self, from)
        })
    }
}

struct Slot(&'static Conns, Origin);

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut open) = self.0 .0.lock() {
            if let Some(n) = open.get_mut(&self.1) {
                *n -= 1;
                if *n == 0 {
                    open.remove(&self.1);
                }
            }
        }
    }
}

/// Atiende una conexión nueva en su hilo. Con muchas a medias, espera: las siguientes se quedan en
/// la cola del sistema.
fn admit(stream: Connection, proxy: &EventLoopProxy<UserEvent>) {
    let new = loop {
        match CONNS.take(Origin::New) {
            Some(slot) => break slot,
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let proxy = proxy.clone();
    let _ = std::thread::Builder::new().name("mcp-conn".into()).spawn(move || serve(stream, new, proxy));
}

/// Pasa a `each` cada conexión que llega. Si fallan seguidas (sin descriptores libres, por ejemplo)
/// espera cada vez más, hasta un segundo: el fallo vuelve al momento y el hilo no pararía.
#[cfg(any(unix, test))]
fn accept_all<S>(incoming: impl Iterator<Item = std::io::Result<S>>, mut each: impl FnMut(S)) {
    let mut failures = 0u32;
    for stream in incoming {
        match stream {
            Ok(stream) => {
                failures = 0;
                each(stream);
            },
            Err(_) => {
                std::thread::sleep(Duration::from_millis(25 << failures.min(5)).min(Duration::from_secs(1)));
                failures = failures.saturating_add(1);
            },
        }
    }
}

enum BoundedLine {
    Eof,
    Line(String),
    TooLong,
}

fn read_line_bounded<R: BufRead>(reader: &mut R, limit: usize) -> std::io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            if buf.is_empty() && !too_long {
                return Ok(BoundedLine::Eof);
            }
            break;
        }
        if let Some(pos) = memchr::memchr(b'\n', avail) {
            if !too_long && buf.len() + pos <= limit {
                buf.extend_from_slice(&avail[..pos]);
            } else {
                too_long = true;
            }
            reader.consume(pos + 1);
            break;
        }
        let n = avail.len();
        if !too_long && buf.len() + n <= limit {
            buf.extend_from_slice(avail);
        } else {
            too_long = true;
            buf.clear();
        }
        reader.consume(n);
    }
    if too_long {
        return Ok(BoundedLine::TooLong);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf).map(BoundedLine::Line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(windows)]
fn start(proxy: EventLoopProxy<UserEvent>) {
    let Ok(mut listener) = ipc::Listener::bind() else { return };
    if std::thread::Builder::new()
        .name("mcp".into())
        .spawn(move || {
            let mut failures = 0u32;
            loop {
                match listener.accept() {
                    Ok(stream) => {
                        failures = 0;
                        admit(stream, &proxy);
                    },
                    Err(_) => {
                        failures = failures.saturating_add(1);
                        if failures > 16 {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    },
                }
            }
        })
        .is_ok()
    {
        let _ = SOCKET.set(ipc::address(std::process::id()));
    }
}

#[cfg(windows)]
fn find_socket() -> Option<Connection> {
    // No se abre una ruta arbitraria de MIDTERM_SOCKET. Solo canales del usuario
    // creados por un antecesor, comprobando también su pid en el kernel.
    ancestors(std::process::id()).into_iter().skip(1).find_map(|pid| Connection::connect(pid).ok())
}

/// Abre el socket y atiende a los agentes en otros hilos. Sin socket (no se puede crear), los
/// paneles no llevan `MIDTERM_SOCKET` y el resto sigue igual.
#[cfg(unix)]
fn start(proxy: EventLoopProxy<UserEvent>) {
    let dir = temp_dir();
    clean_stale(&dir);
    let path = socket_of(&dir, std::process::id());
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else { return };
    // La carpeta ya es solo tuya; por si acaso. Quien se cuele antes lo para `peer`.
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let _ = SOCKET.set(path);
    let spawned = std::thread::Builder::new()
        .name("mcp".into())
        .spawn(move || accept_all(listener.incoming(), |stream| admit(stream, &proxy)));
    if spawned.is_err() {
        cleanup();
    }
}

/// La carpeta temporal privada de tu usuario (`_CS_DARWIN_USER_TEMP_DIR` en macOS,
/// `XDG_RUNTIME_DIR` validado en Linux), o un subdirectorio `0700` propio bajo `data_dir()`.
#[cfg(unix)]
fn temp_dir() -> PathBuf {
    if let Some(dir) = ffi::proc::user_temp_dir() {
        return dir;
    }
    let fallback = crate::config::data_dir().join("run");
    if crate::os::private_dir().create(&fallback).is_ok() {
        return fallback;
    }
    std::env::temp_dir()
}

#[cfg(unix)]
fn socket_of(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("midterm-{pid}.sock"))
}

/// El socket de la midterm en la que corre este proceso: el de `MIDTERM_SOCKET` (solo si el par
/// en el kernel pertenece a nuestra cadena de antecesores) o el de su antecesor que sea midterm.
#[cfg(unix)]
fn find_socket() -> Option<Connection> {
    let chain = ancestors(std::process::id());
    let connect = |p: &Path| Connection::connect(p).ok().filter(|s| peer(s).is_some_and(|pid| chain.contains(&pid)));
    if let Some(s) = std::env::var_os(ENV).and_then(|p| connect(Path::new(&p))) {
        return Some(s);
    }
    let dir = temp_dir();
    chain.iter().skip(1).find_map(|&pid| connect(&socket_of(&dir, pid)))
}

/// Borra el socket (al salir).
pub fn cleanup() {
    #[cfg(unix)]
    if let Some(p) = SOCKET.get() {
        let _ = std::fs::remove_file(p);
    }
}

/// Sockets de midterms que ya no existen (se cerraron sin `cleanup`: un fallo, `kill`).
#[cfg(unix)]
fn clean_stale(dir: &Path) {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let me = rustix::process::getuid().as_raw();
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) =
            name.to_str().and_then(|n| n.strip_prefix("midterm-")?.strip_suffix(".sock")?.parse::<i32>().ok())
        else {
            continue;
        };
        let path = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if !meta.file_type().is_socket() || meta.uid() != me {
            continue;
        }
        // `kill` con la señal 0 solo comprueba si el proceso existe.
        let dead = rustix::process::Pid::from_raw(pid)
            .is_some_and(|p| rustix::process::test_kill_process(p) == Err(rustix::io::Errno::SRCH));
        if dead {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Agrupa la serialización de las propiedades pequeñas en una escritura. Las imágenes grandes
/// se escriben directamente, sin acumular otra copia de la respuesta en la memoria del puente.
fn write_message(out: &Mutex<BufWriter<impl Write>>, msg: &Value) {
    if let Ok(mut writer) = out.lock() {
        let _ = writeln!(writer, "{msg}").and_then(|_| writer.flush());
    }
}

/// Atiende una conexión (un agente) hasta que la cierra. Cada herramienta va en su hilo: los
/// agentes piden varias a la vez y una captura no tiene por qué esperar a otra.
fn serve(stream: Connection, new: Slot, proxy: EventLoopProxy<UserEvent>) {
    let Some(pid) = peer(&stream) else { return };
    static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);
    let client = Arc::new(Client::new(NEXT_CLIENT.fetch_add(1, Ordering::Relaxed), ancestors(pid)));
    let from = match dispatch(&proxy, &client, &Arc::new(Request::new()), "_pane", json!({})) {
        Ok(out) => out.first().and_then(|v| v["pane"].as_u64()).map_or(Origin::Outside, Origin::Pane),
        // La App se cierra o no contesta.
        Err(_) => return,
    };
    let Some(_slot) = CONNS.take(from) else { return };
    drop(new);
    let allowed = move || from != Origin::Outside && enabled();
    serve_calls(stream, allowed, move |request, tool, args| dispatch(&proxy, &client, request, tool, args));
}

fn serve_calls(
    stream: Connection,
    allowed: impl Fn() -> bool,
    dispatch: impl Fn(&Arc<Request>, &str, Value) -> Outcome + Clone + Send + 'static,
) {
    let Ok(read) = stream.try_clone() else { return };
    let out = Arc::new(Mutex::new(BufWriter::with_capacity(16 * 1024, stream)));
    let active = Arc::new(Mutex::new(HashMap::<Value, Arc<Request>>::new()));
    let mut reader = BufReader::new(read);
    loop {
        let line = match read_line_bounded(&mut reader, MAX_MCP_LINE) {
            Ok(BoundedLine::Line(line)) => line,
            Ok(BoundedLine::TooLong) => {
                write_message(
                    &out,
                    &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Request too large."}}),
                );
                continue;
            },
            Ok(BoundedLine::Eof) | Err(_) => break,
        };
        #[cfg(windows)]
        if line == "\0" {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            write_message(&out, &parse_error());
            continue;
        };
        if msg["method"] == "notifications/cancelled" {
            if let Ok(calls) = active.lock() {
                if let Some(request) = calls.get(&msg["params"]["requestId"]) {
                    request.cancel();
                }
            }
            continue;
        }
        let inside = allowed();
        if !inside || msg.get("method").and_then(Value::as_str) != Some("tools/call") {
            if let Some(r) = handle(&msg, inside, |_, _| unreachable!()) {
                write_message(&out, &r);
            }
            continue;
        }
        let Some(id) = msg.get("id").filter(|id| id.is_string() || id.is_number()).cloned() else { continue };
        let request = Arc::new(Request::new());
        {
            let Ok(mut calls) = active.lock() else { break };
            if calls.contains_key(&id) {
                drop(calls);
                write_message(
                    &out,
                    &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"Duplicate request ID."}}),
                );
                continue;
            }
            if calls.len() >= MAX_MCP_INFLIGHT {
                drop(calls);
                write_message(
                    &out,
                    &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"Too many concurrent tool calls."}}),
                );
                continue;
            }
            calls.insert(id.clone(), request.clone());
        }
        let (writer, pending, send) = (out.clone(), active.clone(), dispatch.clone());
        let spawned = std::thread::Builder::new().name("mcp-call".into()).spawn(move || {
            let ask = |tool: &str, args| {
                if request.cancelled() {
                    return Err("Cancelled.".into());
                }
                send(&request, tool, args)
            };
            let result = handle(&msg, true, |tool, args| run(&ask, tool, args));
            if let Ok(mut calls) = pending.lock() {
                calls.remove(&msg["id"]);
            }
            if let Some(r) = result.filter(|_| !request.cancelled()) {
                write_message(&writer, &r);
            }
        });
        if spawned.is_err() {
            if let Ok(mut calls) = active.lock() {
                calls.remove(&id);
            }
            write_message(
                &out,
                &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"Could not start tool."}}),
            );
        }
    }
}

/// Pide la herramienta a la App y espera su respuesta.
fn dispatch(
    proxy: &EventLoopProxy<UserEvent>,
    client: &Arc<Client>,
    request: &Arc<Request>,
    tool: &str,
    args: Value,
) -> Outcome {
    let (reply, rx) = request.channel()?;
    let call = Call { client: client.clone(), tool: tool.to_string(), args, reply, request: request.clone() };
    proxy.send_event(UserEvent::Mcp(Box::new(call))).map_err(|_| "midterm is closing.".to_string())?;
    rx.recv_timeout(WAIT).map_err(|_| "midterm did not answer in time.".to_string())?.content()
}

/// Canal de una conexión con la App. Los reintentos y los pasos del lote comparten su identidad.
type Ask<'a> = dyn Fn(&str, Value) -> Outcome + 'a;

fn run(ask: &Ask<'_>, tool: &str, args: Value) -> Outcome {
    match tool {
        "browser_navigate" => navigate(ask, args),
        "browser_wait" => wait(ask, &args),
        "browser_batch" => batch(ask, &args),
        "browser_click" | "browser_fill" | "browser_press" | "browser_scroll" => act(ask, tool, args),
        "browser_screenshot" => screenshot(ask, args),
        _ => ask(tool, args),
    }
}

/// Pide `tool` a la App y lo repite mientras la página diga que su elemento aún no está listo
/// (errores con `RETRY`), hasta `limit` o hasta que la página diga que ha dejado de cambiar
/// (`GAVE_UP`). Devuelve también lo que ha tardado; el error dice si era de esos (el elemento no
/// estaba listo). Cada intento lleva su número (`attempt`): el primero marca el principio.
fn ask_ready(
    ask: &Ask<'_>,
    tool: &str,
    args: &Value,
    limit: Duration,
) -> Result<(Vec<Value>, Duration), (String, bool)> {
    let since = Instant::now();
    for attempt in 0u64.. {
        let t = Instant::now();
        let mut a = args.clone();
        a["attempt"] = attempt.into();
        match ask(tool, a) {
            Err(e) if e.starts_with(GAVE_UP) && args.get("timeout_ms").is_none() => {
                return Err((not_coming(&e[GAVE_UP.len()..], since.elapsed()), true));
            },
            Err(e) if e.starts_with(RETRY) || e.starts_with(GAVE_UP) => {
                if since.elapsed() >= limit {
                    let mut e = e.trim_start_matches(['\u{2}', '\u{3}']).to_string();
                    if !limit.is_zero() {
                        e.push_str(&format!(" (waited {} for it)", secs(limit)));
                    }
                    return Err((e, true));
                }
                if !cfg!(test) {
                    std::thread::sleep(check_interval(t.elapsed()).min(limit.saturating_sub(since.elapsed())));
                }
            },
            r => return r.map(|out| (out, since.elapsed())).map_err(|e| (e, false)),
        }
    }
    unreachable!()
}

/// El error de un elemento que no llega: la página ha dejado de cambiar tras `waited`.
fn not_coming(e: &str, waited: Duration) -> String {
    if waited < Duration::from_millis(100) {
        return e.to_string();
    }
    format!("{e} (waited {}: the page stopped changing)", secs(waited))
}

/// Lo que espera una acción a que su elemento esté listo (`timeout_ms`).
fn ready_limit(args: &Value) -> Duration {
    Duration::from_millis(args["timeout_ms"].as_f64().map_or(ACT_WAIT_MS, |ms| ms.max(0.0) as u64).min(WAIT_MAX_MS))
}

/// `browser_screenshot`: de toda la vista o, con un elemento, solo de lo que ocupa.
fn screenshot(ask: &Ask<'_>, mut args: Value) -> Outcome {
    let has_target = ["ref", "text", "selector"].iter().any(|k| args[k].as_str().is_some_and(|s| !s.trim().is_empty()));
    let scale = args["scale"].as_f64().unwrap_or(if has_target { 1.0 } else { 0.75 });
    args["scale"] = scale.clamp(0.1, 1.0).into();
    if !has_target {
        args["rect"] = Value::Null;
        return ask("browser_screenshot", args);
    }
    let (area, _) = ask_ready(ask, "_browser_rect", &args, ready_limit(&args)).map_err(|(e, _)| e)?;
    let area = area.into_iter().next().unwrap_or_default();
    let r: Vec<f64> = area["rect"].as_array().map(|r| r.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
    let [_, _, w, h] = r.as_slice() else { return Err("Missing screenshot area.".into()) };
    args["rect"] = area["rect"].clone();
    args["pane"] = area["pane"].clone();
    let mut out = ask("browser_screenshot", args)?;
    if let Some(what) = area["what"].as_str() {
        out.insert(0, text(format!("{what}, {}×{} CSS px.", w.round(), h.round())));
    }
    Ok(out)
}

/// Los pasos intermedios de un lote también usan `snapshot: false`.
fn wants_look(args: &Value) -> bool {
    args["snapshot"].as_bool() != Some(false)
}

/// Lo que ha cambiado en la página desde la última mirada del agente o, si es una página que aún
/// no ha visto, sus controles. También tras un fallo, sin repetir la página entera.
fn look(ask: &Ask<'_>, pane: Option<u64>, max: usize) -> Option<String> {
    let mut q = json!({ "max": max });
    if let Some(p) = pane {
        q["pane"] = p.into();
    }
    let r = ask("_browser_look", q).ok()?.into_iter().next()?;
    let text = r["text"].as_str()?.trim_end();
    if text.is_empty() {
        return None;
    }
    let head = if r["mode"] == "diff" { "Changes:" } else { "Page:" };
    Some(format!("{head}\n{text}"))
}

/// Añade `note` al texto de la respuesta.
fn append(out: &mut Vec<Value>, note: &str) {
    if note.is_empty() {
        return;
    }
    match out.iter_mut().find(|v| v["type"] == "text") {
        Some(t) if t["text"] == "" => t["text"] = note.into(),
        Some(t) => t["text"] = format!("{}\n{note}", t["text"].as_str().unwrap_or("")).into(),
        None => out.push(text(note)),
    }
}

/// La App empieza la carga y dice en qué panel; aquí se espera a que termine (sin ocupar el hilo
/// principal), y a las peticiones con las que la página nueva trae sus datos, para describirla ya
/// completa.
fn navigate(ask: &Ask<'_>, args: Value) -> Outcome {
    let look_after = wants_look(&args);
    let started = ask("browser_navigate", args)?;
    let started = started.into_iter().next().unwrap_or_default();
    let pane = started["pane"].as_u64().ok_or("No browser pane.")?;
    let extra = json!({ "network": started["network"], "console": started["console"] });
    let watch =
        Watch { grace: START_WAIT, requests: REQUEST_WAIT, inflight: started["inflight"].as_u64().unwrap_or(0) };
    let (state, _, busy) = wait_load(ask, pane, &extra, &watch)?;
    let mut out = vec![text(navigate_report(pane, &state, busy))];
    append(&mut out, &diagnostics(&state));
    if !state["error"].is_null() {
        return Err(texts(&out));
    }
    if look_after && !busy {
        append(&mut out, &look(ask, Some(pane), LIST_MAX).unwrap_or_default());
    }
    Ok(out)
}

/// Qué esperar tras empezar una carga o hacer una acción.
#[derive(Default)]
struct Watch {
    /// Lo que se espera a ver empezar una carga; si no empieza, ya está.
    grace: Duration,
    /// Lo que se espera, como mucho, a que acaben las peticiones que pasen de `inflight` (las que
    /// ha empezado la acción) o, tras una carga, las de la página nueva.
    requests: Duration,
    inflight: u64,
}

/// Lo que hay que esperar tras una acción: si la página dice que ha empezado a cargar otra
/// (`nav`), hasta ver la carga; si dice que no, solo un momento para lo que haga después; si no lo
/// sabe (sin Navigation API), lo de siempre.
fn action_watch(before: &Value) -> Watch {
    let grace = match before["nav"].as_bool() {
        Some(true) => START_WAIT,
        Some(false) => QUIET,
        None => SETTLE,
    };
    Watch { grace, requests: REQUEST_WAIT, inflight: before["inflight"].as_u64().unwrap_or(0) }
}

/// Espera a que el navegador `pane` cargue lo que haya empezado (hasta `LOAD_WAIT`) y a las
/// peticiones de `w`, preguntando a la App por su estado (`extra`: lo que se pide además). Una
/// carga se ve en curso (`busy`) o, si ha sido más rápida que la pregunta, por su marca en el
/// registro de red (`pages`). Devuelve el estado, si ha cargado algo y si sigue cargando.
fn wait_load(ask: &Ask<'_>, pane: u64, extra: &Value, w: &Watch) -> Result<(Value, bool, bool), String> {
    let since = Instant::now();
    let mut started = false;
    let mut loaded_at = None;
    // Cuándo se vio por última vez una petición en curso: lo que haga la página con su respuesta
    // (pintar los datos, navegar, `pushState`) llega justo después.
    let mut last_request: Option<Duration> = None;
    loop {
        let mut q = extra.clone();
        q["pane"] = pane.into();
        let state = ask("_browser_state", q)?.into_iter().next().unwrap_or_default();
        let busy = state["busy"].as_bool().unwrap_or(false);
        started |= busy || state["pages"].as_u64().is_some_and(|n| n > 0);
        let t = since.elapsed();
        if busy {
            loaded_at = None;
            if t >= LOAD_WAIT {
                return Ok((state, true, true));
            }
            std::thread::sleep(POLL);
            continue;
        }
        let from = if started { *loaded_at.get_or_insert(t) } else { Duration::ZERO };
        // Tras una carga, las peticiones de la página nueva (las de antes se han olvidado).
        let base = if started { 0 } else { w.inflight };
        let pending = state["inflight"].as_u64().is_some_and(|n| n > base);
        if pending {
            last_request = Some(t);
        }
        let quiet = last_request.map_or(Duration::ZERO, |r| r + QUIET);
        let until = if pending {
            (from + w.requests).max(w.grace)
        } else if started {
            quiet.max(from + QUIET)
        } else {
            quiet.max(w.grace)
        };
        if t >= until || t >= LOAD_WAIT {
            return Ok((state, started, false));
        }
        std::thread::sleep(POLL.min(until - t).max(Duration::from_millis(1)));
    }
}

/// Un clic, un `fill`, una tecla o un scroll: la App lo hace (repitiéndolo mientras el elemento no
/// esté listo: no existe aún, no se ve, está desactivado) y, con la marca de antes que trae su
/// respuesta (`take_meta`), se mira qué ha provocado: otra página, errores, peticiones fallidas, y
/// lo que ha cambiado en la página.
fn act(ask: &Ask<'_>, tool: &str, args: Value) -> Outcome {
    let look_after = wants_look(&args);
    let (mut out, waited) = match ask_ready(ask, tool, &args, ready_limit(&args)) {
        Ok(r) => r,
        // Lo que sí hay, para acertar a la próxima sin pedir otro esquema (si es un error de la
        // página: con un elemento que no está, no se ve…).
        Err((mut e, true)) => {
            if let Some(l) = look_after.then(|| look(ask, args["pane"].as_u64(), ERROR_MAX)).flatten() {
                e.push_str(&format!("\n{l}"));
            }
            return Err(e);
        },
        Err((e, false)) => return Err(e),
    };
    let Some(before) = take_meta(&mut out) else { return Ok(out) };
    let Some(pane) = before["pane"].as_u64() else { return Ok(out) };
    if waited >= Duration::from_millis(200) {
        append(&mut out, &format!("Ready after {}.", secs(waited)));
    }
    let extra = json!({ "console": before["console"], "network": before["network"] });
    // Si el navegador ya no está (la acción lo ha cerrado), basta con lo que ha dicho la página.
    let Ok((state, loaded, busy)) = wait_load(ask, pane, &extra, &action_watch(&before)) else {
        return Ok(out);
    };
    append(&mut out, &settle_report(&before, &state, loaded, busy));
    if !state["error"].is_null() {
        return Err(texts(&out));
    }
    if look_after && !busy {
        let max = if loaded { LIST_MAX } else { DIFF_MAX };
        append(&mut out, &look(ask, Some(pane), max).unwrap_or_default());
    }
    Ok(out)
}

/// `browser_batch`: los pasos uno tras otro, como si fueran llamadas sueltas, hasta el primero que
/// falla. Solo el último (o el que falla) añade lo que se ve después.
fn batch(ask: &Ask<'_>, args: &Value) -> Outcome {
    let steps = args["steps"].as_array().filter(|s| !s.is_empty()).ok_or(
        "Pass `steps`, a list like [{\"tool\": \"fill\", \"text\": \"Email\", \"value\": \"…\"}, {\"tool\": \"click\", \"text\": \"Sign in\"}].",
    )?;
    if steps.len() > BATCH_MAX {
        return Err(format!("At most {BATCH_MAX} steps per batch."));
    }
    // Detecta un nombre erróneo antes de ejecutar pasos que puedan enviar un formulario.
    let tools = steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let name = step["tool"].as_str().unwrap_or("");
            let tool = batch_tool(name).ok_or_else(|| format!("Step {}: unknown tool `{}`.", i + 1, clip(name, 60)))?;
            if tool == "browser_snapshot" && i + 1 != steps.len() {
                return Err("Use snapshot only as the last step.".to_string());
            }
            Ok(tool)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut lines = Vec::new();
    for (i, (step, tool)) in steps.iter().zip(tools).enumerate() {
        let (n, last) = (i + 1, i + 1 == steps.len());
        let a = step_args(step, args, last);
        match run(ask, tool, a) {
            Ok(out) => {
                let report = texts(&out);
                if !report.is_empty() {
                    lines.push(if last { report } else { format!("{n}. {report}") });
                }
            },
            Err(e) => {
                lines.push(format!("{n}. Failed: {e}"));
                if !last {
                    lines.push(format!("Steps {}–{} were not run.", n + 1, steps.len()));
                    if wants_look(args) && wants_look(step) {
                        let pane = step.get("pane").unwrap_or(&args["pane"]).as_u64();
                        lines.extend(look(ask, pane, ERROR_MAX));
                    }
                }
                return Err(lines.join("\n"));
            },
        }
    }
    let count = steps.len();
    lines.insert(0, format!("{count} step{} OK.", if count == 1 { "" } else { "s" }));
    Ok(vec![text(lines.join("\n"))])
}

fn step_args(step: &Value, batch: &Value, last: bool) -> Value {
    let mut args = step.clone();
    if let Some(o) = args.as_object_mut() {
        o.remove("tool");
        o.insert("_batch".into(), true.into());
        if let Some(pane) = batch.get("pane") {
            o.entry("pane").or_insert_with(|| pane.clone());
        }
        if !last || !wants_look(batch) {
            o.insert("snapshot".into(), false.into());
        }
    }
    args
}

/// La herramienta de un paso de `browser_batch` (`click` o `browser_click`).
fn batch_tool(name: &str) -> Option<&'static str> {
    let name = name.trim();
    let name = name.strip_prefix("browser_").unwrap_or(name);
    Some(match name {
        "navigate" => "browser_navigate",
        "click" => "browser_click",
        "fill" => "browser_fill",
        "press" => "browser_press",
        "scroll" => "browser_scroll",
        "wait" => "browser_wait",
        "snapshot" => "browser_snapshot",
        _ => return None,
    })
}

/// Los textos de una respuesta, juntos.
fn texts(out: &[Value]) -> String {
    out.iter().filter_map(|v| v["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// Quita de la respuesta de la App lo que no es contenido para el agente (el último elemento, si
/// no tiene `type`).
fn take_meta(out: &mut Vec<Value>) -> Option<Value> {
    if out.last().is_some_and(|v| v.get("type").is_none()) {
        out.pop()
    } else {
        None
    }
}

/// Lo que ha pasado tras una acción: otra página (vista cargando o por su marca, `pages`), otra
/// URL en la misma página (una SPA), y los errores de consola y peticiones fallidas nuevos.
fn settle_report(before: &Value, state: &Value, loaded: bool, busy: bool) -> String {
    let loaded = loaded || state["pages"].as_u64().is_some_and(|n| n > 0);
    let mut out = Vec::new();
    let url = clip(state["url"].as_str().unwrap_or(""), 300);
    let title = state["title"].as_str().map(|t| format!(" — \"{}\"", clip(t, 120))).unwrap_or_default();
    if let Some(e) = state["error"].as_str() {
        out.push(format!("The page could not load {url}: {e}"));
    } else if busy {
        out.push(format!("The page is still loading {url} after {} s.", LOAD_WAIT.as_secs()));
    } else if loaded {
        out.push(format!("The page loaded {url}{title}: refs from earlier snapshots no longer work."));
    } else if state["url"] != before["url"] {
        out.push(format!("The URL is now {url}{title}."));
    }
    let issues = diagnostics(state);
    if !issues.is_empty() {
        out.push(issues);
    }
    out.join("\n")
}

fn diagnostics(state: &Value) -> String {
    let mut out = Vec::new();
    let list = |k: &str| -> Vec<String> {
        let items = state[k].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut lines = Vec::new();
        for group in items.chunk_by(|a, b| a == b) {
            if let Some(s) = group[0].as_str() {
                let count = if group.len() > 1 { format!(" ×{}", group.len()) } else { String::new() };
                lines.push(format!("  {s}{count}"));
            }
        }
        lines
    };
    let errors = list("errors");
    if !errors.is_empty() {
        out.push(format!("New console errors:\n{}", errors.join("\n")));
    }
    let failed = list("failed");
    if !failed.is_empty() {
        out.push(format!("Failed requests:\n{}", failed.join("\n")));
    }
    out.join("\n")
}

/// El plazo de `browser_wait`, si se le ha pedido esperar a algo.
fn wait_limit(args: &Value) -> Result<Duration, String> {
    let any = ["selector", "ref", "text", "url"].iter().any(|k| args[k].as_str().is_some_and(|s| !s.trim().is_empty()))
        || args["network_idle"].as_bool() == Some(true);
    if !any {
        return Err("Pass what to wait for: `selector`, `text`, `url` and/or `network_idle: true`.".into());
    }
    let ms = args["timeout_ms"].as_f64().map_or(WAIT_DEFAULT_MS, |ms| ms.max(0.0) as u64);
    Ok(Duration::from_millis(ms.min(WAIT_MAX_MS)))
}

/// `browser_wait`: repite la comprobación de la App (`_browser_check`) hasta que se cumple o se
/// acaba el plazo, siempre en el mismo navegador.
fn wait(ask: &Ask<'_>, args: &Value) -> Outcome {
    let limit = wait_limit(args)?;
    let since = Instant::now();
    let mut q = args.clone();
    loop {
        let t = Instant::now();
        let r = ask("_browser_check", q.clone())?.into_iter().next().unwrap_or_default();
        let cost = t.elapsed();
        if let Some(p) = r["pane"].as_u64() {
            q["pane"] = p.into();
        }
        let info = r["info"].as_str().unwrap_or("");
        if r["ok"].as_bool() == Some(true) {
            let mut out = if args["_batch"] == true {
                Vec::new()
            } else if since.elapsed() < Duration::from_millis(200) {
                vec![text("Ready.")]
            } else {
                vec![text(format!("Ready in {}.", secs(since.elapsed())))]
            };
            if wants_look(args) {
                append(&mut out, &look(ask, r["pane"].as_u64(), DIFF_MAX).unwrap_or_default());
            }
            return Ok(out);
        }
        if since.elapsed() >= limit {
            let mut e = format!("Timed out after {}: {info}.", secs(limit));
            if let Some(l) = wants_look(args).then(|| look(ask, r["pane"].as_u64(), ERROR_MAX)).flatten() {
                e.push_str(&format!("\n{l}"));
            }
            return Err(e);
        }
        std::thread::sleep(check_interval(cost).min(limit.saturating_sub(since.elapsed())));
    }
}

/// Cada cuánto repetir una comprobación de `browser_wait` que ha tardado `cost`: a menudo si es
/// barata y, en páginas enormes (leer su texto cuesta), sin pasar del ~10 % de su tiempo.
fn check_interval(cost: Duration) -> Duration {
    (cost * 9).clamp(CHECK_MIN, CHECK_MAX)
}

fn navigate_report(pane: u64, state: &Value, busy: bool) -> String {
    let url = clip(state["url"].as_str().unwrap_or(""), 300);
    if let Some(e) = state["error"].as_str() {
        return format!("Browser pane {pane} could not load {url}: {e}");
    }
    if state["shown"].as_bool() == Some(false) && state["created"].as_bool() == Some(false) {
        return format!("Browser pane {pane} will load {url} when it is on screen (its tab is not active).");
    }
    let title = state["title"].as_str().map(|t| format!(" — \"{}\"", clip(t, 120))).unwrap_or_default();
    if busy {
        return format!("Browser pane {pane} is still loading {url}{title} after {} s.", LOAD_WAIT.as_secs());
    }
    format!("Loaded {url}{title} in browser pane {pane}.")
}

/// El pid de quien se conecta, si es de tu usuario.
#[cfg(windows)]
fn peer(s: &Connection) -> Option<u32> {
    s.peer()
}

#[cfg(unix)]
fn peer(s: &Connection) -> Option<u32> {
    let (uid, pid) = ffi::proc::peer(s.as_fd())?;
    (uid == rustix::process::getuid().as_raw()).then_some(pid)
}

/// El proceso y sus antecesores, hasta `launchd`, comprobando `start_us` para impedir
/// atribución falsa por reutilización de PIDs (especialmente en Windows).
fn ancestors(pid: u32) -> Vec<u32> {
    let mut out = vec![pid];
    let mut cur = match ffi::proc::info(pid as i32) {
        Some(i) => i,
        None => return out,
    };
    while out.len() < 64 {
        let pp = cur.ppid;
        if pp <= 1 || out.contains(&pp) {
            break;
        }
        let Some(pinfo) = ffi::proc::info(pp as i32) else { break };
        if cur.start_us > 0 && pinfo.start_us > 0 && pinfo.start_us > cur.start_us {
            break;
        }
        out.push(pp);
        cur = pinfo;
    }
    out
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
        #[cfg(windows)]
        let _ = to_sock.finish();
        #[cfg(unix)]
        let _ = to_sock.shutdown(std::net::Shutdown::Write);
    });
    // Reenvía las capturas por trozos, sin esperar a tener una línea de varios MB en memoria.
    let _ = forward(BufReader::with_capacity(32 * 1024, sock), std::io::stdout().lock());
    0
}

fn forward(mut reader: impl BufRead, mut writer: impl Write) -> std::io::Result<()> {
    loop {
        let chunk = match reader.fill_buf() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if chunk.is_empty() {
            return writer.flush();
        }
        writer.write_all(chunk)?;
        if chunk.contains(&b'\n') {
            writer.flush()?;
        }
        let len = chunk.len();
        reader.consume(len);
    }
}

// ───────────────────────── Utilidades ─────────────────────────

fn base64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Una duración para el agente: `1.2 s`, `42 s`.
pub fn secs(d: Duration) -> String {
    let s = d.as_secs_f32();
    if s < 10.0 {
        format!("{s:.1} s")
    } else {
        format!("{} s", s.round() as u64)
    }
}

/// Los primeros `max` caracteres de `s` (con `…` si sobra).
pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Lo último de `s` que cabe en `max` caracteres, empezando en una línea entera, con una nota de
/// lo que se ha quitado delante.
pub fn tail(s: &str, max: usize) -> String {
    if s.len() <= max || s.chars().count() <= max {
        return s.to_string();
    }
    let mut start = s.char_indices().rev().nth(max.saturating_sub(1)).map_or(0, |(i, _)| i);
    if !s[..start].ends_with('\n') {
        if let Some(n) = s[start..].find('\n').filter(|n| start + n + 1 < s.len()) {
            start += n + 1;
        }
    }
    let omitted = s[..start].lines().count();
    format!("[… {omitted} earlier lines omitted]\n{}", &s[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Sink {
        bytes: Vec<u8>,
        writes: usize,
        largest: usize,
        flushes: usize,
    }

    impl Write for Sink {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            self.largest = self.largest.max(data.len());
            self.bytes.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn catalog_is_written_and_flushed_in_one_go() {
        let message = json!({"jsonrpc":"2.0","id":1,"result":{"tools":all_tools()}});
        let writer = Mutex::new(BufWriter::with_capacity(16 * 1024, Sink::default()));
        write_message(&writer, &message);
        let writer = writer.lock().unwrap();
        let sink = writer.get_ref();
        assert_eq!((sink.writes, sink.flushes), (1, 1));
        assert_eq!(sink.bytes, format!("{message}\n").as_bytes());
    }

    #[test]
    fn bridge_streams_large_images_and_preserves_json_framing() {
        let bytes = vec![0x1f; 1_048_579];
        let (send, receive) = mpsc::channel();
        Reply(Arc::new(send)).screenshot(Ok(bytes.clone()));
        let call = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"browser_screenshot"}});
        let msg = handle(&call, true, |_, _| receive.recv().unwrap().content()).unwrap();
        let image = &msg["result"]["content"][0];
        assert_eq!(image["mimeType"], "image/png");
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(image["data"].as_str().unwrap()).unwrap(), bytes);
        let source = format!("{}\n{msg}\n{}\n", text("ñ\n🔍"), text("✅"));
        let mut sink = Sink::default();
        forward(BufReader::with_capacity(4093, source.as_bytes()), &mut sink).unwrap();
        assert!(sink.largest <= 4093);
        assert!(sink.flushes >= 2);
        assert_eq!(sink.bytes, source.as_bytes());
        assert_eq!(Answer::Screenshot(Err("Hidden".into())).content().unwrap_err(), "Hidden");
    }

    #[test]
    fn cancellation_wakes_the_current_step_and_does_not_run_the_rest() {
        #[cfg(windows)]
        let (mut client, server) = {
            let mut listener = ipc::Listener::bind().unwrap();
            (Connection::connect(std::process::id()).unwrap(), listener.accept().unwrap())
        };
        #[cfg(unix)]
        let (mut client, server) = Connection::pair().unwrap();
        let (events, received) = mpsc::channel();
        let handler = std::thread::spawn(move || {
            serve_calls(
                server,
                || true,
                move |request, tool, _| {
                    if tool == "_browser_check" {
                        let (_reply, rx) = request.channel()?;
                        events.send("waiting").unwrap();
                        let answer = rx.recv_timeout(Duration::from_secs(2)).expect("cancel did not wake the request");
                        events.send("cancelled").unwrap();
                        return answer.content();
                    }
                    events.send("unexpected action").unwrap();
                    Ok(vec![text("clicked")])
                },
            );
        });
        let call = json!({"jsonrpc":"2.0","id":"load","method":"tools/call","params":{
            "name":"browser_batch","arguments":{"steps":[{"tool":"wait","text":"Ready"},{"tool":"click","text":"Save"}]}
        }});
        writeln!(client, "{call}").unwrap();
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), "waiting");
        let cancel = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"load"}});
        writeln!(client, "{cancel}").unwrap();
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), "cancelled");
        let ping = json!({"jsonrpc":"2.0","id":9,"method":"ping"});
        writeln!(client, "{ping}").unwrap();
        #[cfg(windows)]
        client.finish().unwrap();
        #[cfg(unix)]
        client.shutdown(std::net::Shutdown::Write).unwrap();
        #[cfg(unix)]
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let responses = BufReader::new(client).lines().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(responses.len(), 1);
        assert_eq!(serde_json::from_str::<Value>(&responses[0]).unwrap()["id"], 9);
        handler.join().unwrap();
        assert!(received.try_recv().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn disabling_tools_applies_to_an_open_connection() {
        let (mut client, server) = Connection::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let allowed = Arc::new(AtomicBool::new(true));
        let permission = allowed.clone();
        let handler = std::thread::spawn(move || {
            serve_calls(server, || permission.load(Ordering::Acquire), |_, _, _| panic!("permission revoked"));
        });
        let mut reader = BufReader::new(client.try_clone().unwrap());
        let mut query = |method: &str| {
            let msg = json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"name":"list_panes"}});
            writeln!(client, "{msg}").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()["result"].take()
        };
        assert!(!query("tools/list")["tools"].as_array().unwrap().is_empty());
        allowed.store(false, Ordering::Release);
        assert_eq!(query("tools/list")["tools"], json!([]));
        assert_eq!(query("tools/call")["isError"], true);
        client.shutdown(std::net::Shutdown::Write).unwrap();
        handler.join().unwrap();
    }

    #[test]
    fn a_pane_cannot_use_up_the_connections_of_the_others() {
        static CONNS: Conns = Conns(Mutex::new(BTreeMap::new()));
        let take = |from, n: usize| (0..n).filter_map(|_| CONNS.take(from)).collect::<Vec<_>>();
        let outside = take(Origin::Outside, 100);
        assert_eq!(outside.len(), MAX_OUTSIDE_CONNS);
        let mut first = take(Origin::Pane(1), 100);
        assert_eq!(first.len(), MAX_PANE_CONNS);
        // Con los demás llenos, cada panel sigue teniendo los suyos.
        assert!((2..50).all(|pane| take(Origin::Pane(pane), MAX_PANE_CONNS).len() == MAX_PANE_CONNS));
        // Al cerrarse una queda su sitio.
        first.pop();
        assert_eq!(take(Origin::Pane(1), 2).len(), 1);
        drop((first, outside));
        assert!(CONNS.0.lock().unwrap().is_empty());
    }

    #[test]
    fn repeated_accept_errors_do_not_spin() {
        let error = || Err(std::io::Error::from(std::io::ErrorKind::Other));
        let incoming = vec![error(), error(), Ok(1), error(), Ok(2)];
        let (since, mut got) = (Instant::now(), Vec::new());
        accept_all(incoming.into_iter(), |n: i32| got.push(n));
        assert_eq!(got, [1, 2]);
        // 25 + 50 ms y, tras una buena, otra vez 25.
        assert!(since.elapsed() >= Duration::from_millis(100), "{:?}", since.elapsed());
    }

    #[test]
    fn cancellation_before_dispatch_prevents_future_attempts() {
        let request = Request::new();
        let (reply, rx) = request.channel().unwrap();
        drop(reply);
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
        request.cancel();
        assert!(request.cancelled());
        assert!(request.channel().is_err());
    }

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
        assert!(tail("uno\ndos\ntres", 8).ends_with("\ndos\ntres"));
        assert!(tail("abcdef\n", 4).ends_with("\ndef\n"));
    }

    #[test]
    fn invalid_arguments_and_private_calls_never_reach_the_app() {
        for (name, args) in [("browser_click", json!(42)), ("_browser_look", json!({}))] {
            let msg = json!({"id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
            let r = handle(&msg, true, |_, _| unreachable!()).unwrap();
            assert_eq!(r["result"]["isError"], true);
        }
    }

    #[test]
    fn catalog_stays_compact_and_exposes_output_controls() {
        let all = all_tools();
        let list = all.as_array().unwrap();
        // Presupuesto en bytes reproducible sin incluir un tokenizador en el binario.
        assert!(INSTRUCTIONS.len() + all.to_string().len() < 8_000);
        let props = |name: &str| &list.iter().find(|t| t["name"] == name).unwrap()["inputSchema"]["properties"];
        for t in ["navigate", "click", "fill", "press", "scroll", "wait", "batch"] {
            assert_eq!(props(&format!("browser_{t}"))["snapshot"]["type"], "boolean");
        }
        for t in ["browser_snapshot", "browser_console", "browser_network", "browser_eval", "read_pane"] {
            assert_eq!(props(t)["max_chars"]["type"], "integer");
            assert_eq!(props(t)["max_chars"]["maximum"], TEXT_MAX);
        }
        for t in ["browser_snapshot", "browser_console", "browser_network", "read_pane"] {
            assert_eq!(props(t)["changes"]["type"], "boolean");
        }
    }

    #[test]
    fn terminal_changes_keep_command_identity_and_ignore_elapsed_time() {
        let client = Client::new(1, vec![]);
        let key = (3, TerminalView::Commands(1), 6000);
        let first = CommandMark::new(1, "bun dev", "running for 1.0 s", "Listening");
        assert!(client.remember_command(key, first, false).is_none());
        let next = CommandMark::new(1, "bun dev", "running for 16 s", "Listening");
        let last = client.remember_command(key, next, true).unwrap();
        assert!(last.same_status(next));
        assert_eq!(last.appended(next, "Listening"), Some(""));
        let read = |id, output: &str| CommandMark::new(id, "bun dev", "exit 1 · 20 s", output);
        let more = "Listening\nError: missing file";
        assert!(!next.same_status(read(1, more)));
        assert_eq!(next.appended(read(1, more), more), Some("Error: missing file"));
        assert_eq!(next.appended(read(2, more), more), None);
        assert_eq!(next.appended(read(1, "Listening…"), "Listening…"), Some("Listening…"));
        assert_eq!(next.appended(read(1, "Rewritten"), "Rewritten"), None);
        assert_eq!(next.appended(read(1, "12345678😺"), "12345678😺"), None);
        assert!(client.remember_command(key, next, false).is_none());
    }

    #[test]
    fn terminal_tail_moves_but_full_screen_repaints_are_complete() {
        let client = Client::new(1, vec![]);
        let lines = (1, TerminalView::Lines(3), 6000);
        let screen = (1, TerminalView::Screen(None), 6000);
        let read = |key, text: &str| client.terminal_text(key, text, true);
        assert_eq!(read(lines, "a\nb\nc"), "a\nb\nc");
        assert_eq!(read(screen, "a\nb\nc"), "a\nb\nc");
        assert_eq!(read(lines, "b\nc\n🚀"), "🚀");
        assert_eq!(read(lines, "b\nc\n🚀"), "No changes.");
        assert_eq!(read(screen, "b\nc\n🚀"), "b\nc\n🚀");
        assert_eq!(read((1, TerminalView::Screen(Some(3)), 6000), "b\nc\n🚀"), "b\nc\n🚀");
        assert_eq!(read(screen, "b\nc\n🚀"), "No changes.");
        assert_eq!(read(lines, "other\ntail"), "other\ntail");
        assert_eq!(read((2, lines.1, 6000), "other\ntail"), "other\ntail");
        assert_eq!(read((1, lines.1, 300), "other\ntail"), "other\ntail");
        assert_eq!(read(lines, ""), "");
        assert_eq!(read(lines, "x"), "x");
        let short = (1, TerminalView::Lines(3), 5);
        assert!(read(short, "very long\nline\nA").ends_with("\nA"));
        assert_eq!(read(short, "line\nA\nAñadí"), "Añadí");
    }

    #[test]
    fn handshake_and_tools() {
        let init =
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } });
        let r = handle(&init, true, |_, _| unreachable!()).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert!(r["result"]["instructions"].is_string());
        // Una versión que no conocemos: la última.
        let init =
            json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "2099-01-01" } });
        let r = handle(&init, true, |_, _| unreachable!()).unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOLS[PROTOCOLS.len() - 1]);
        // Las notificaciones no llevan respuesta.
        assert!(handle(
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            true,
            |_, _| unreachable!()
        )
        .is_none());

        let list = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" });
        let r = handle(&list, true, |_, _| unreachable!()).unwrap();
        let names: Vec<&str> =
            r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"read_pane"));
        // Las del navegador, solo si hay navegador integrado (no en Linux).
        assert_eq!(names.contains(&"browser_screenshot"), crate::web::AVAILABLE);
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

        let r = handle(&json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }), true, |_, _| unreachable!())
            .unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn tool_schemas_are_consistent() {
        let tools = all_tools();
        let tools = tools.as_array().unwrap();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for n in [
            "browser_click",
            "browser_fill",
            "browser_press",
            "browser_scroll",
            "browser_wait",
            "browser_network",
            "browser_batch",
        ] {
            assert!(names.contains(&n), "{n} missing");
        }
        // Las de antes siguen ahí.
        for n in ["browser_navigate", "browser_snapshot", "browser_screenshot", "browser_console", "browser_eval"] {
            assert!(names.contains(&n), "{n} missing");
        }
        let count = names.len();
        crate::sort::ascending(&mut names);
        names.dedup();
        assert_eq!(names.len(), count, "repeated tool names");
        for t in tools {
            let name = t["name"].as_str().unwrap();
            assert!(t["description"].as_str().is_some_and(|d| d.len() > 20), "{name}: description");
            let schema = &t["inputSchema"];
            assert_eq!(schema["type"], "object", "{name}");
            let props = schema["properties"].as_object().unwrap();
            for r in schema["required"].as_array().map(Vec::as_slice).unwrap_or_default() {
                assert!(props.contains_key(r.as_str().unwrap()), "{name}: required {r} is not a property");
            }
            for (k, p) in props {
                assert!(p["type"].is_string(), "{name}.{k}");
                match k.as_str() {
                    "pane" | "ref" | "text" | "selector" | "snapshot" if name.starts_with("browser_") => {
                        assert!(INSTRUCTIONS.split(|c: char| !c.is_alphabetic()).any(|s| s == k), "{name}.{k}");
                    },
                    "max_chars" => assert_eq!(p["maximum"], TEXT_MAX),
                    "timeout_ms" if name != "browser_wait" => assert_eq!(p["default"], ACT_WAIT_MS),
                    _ => assert!(p["description"].as_str().is_some_and(|s| !s.is_empty()), "{name}.{k}"),
                }
            }
            // (solo lee, destructiva, mundo abierto). Codex pregunta antes de las que no solo leen
            // si son lo segundo o lo tercero: que una nueva no se quede sin decidir.
            let a = &t["annotations"];
            let hints = ["readOnlyHint", "destructiveHint", "openWorldHint"].map(|k| a[k].as_bool());
            let expected = match name {
                "browser_navigate" => [Some(false), Some(false), Some(true)],
                "browser_scroll" => [Some(false), Some(false), Some(false)],
                "browser_click" | "browser_fill" | "browser_press" | "browser_batch" | "browser_eval" => {
                    [Some(false), Some(true), Some(true)]
                },
                "list_panes" | "read_pane" | "browser_snapshot" | "browser_wait" | "browser_screenshot"
                | "browser_console" | "browser_network" => [Some(true), None, Some(false)],
                _ => panic!("{name}: no annotations decided"),
            };
            assert_eq!(hints, expected, "{name}");
        }
        // El modo compacto del esquema y los elementos por referencia.
        let snap = tools.iter().find(|t| t["name"] == "browser_snapshot").unwrap();
        assert_eq!(snap["inputSchema"]["properties"]["interactive"]["type"], "boolean");
        let click = tools.iter().find(|t| t["name"] == "browser_click").unwrap();
        assert!(
            click["inputSchema"]["properties"]["ref"].is_object()
                && click["inputSchema"]["properties"]["selector"].is_object()
        );
        assert!(INSTRUCTIONS.contains("browser_batch") && INSTRUCTIONS.contains("browser_network"));
        for t in ["browser_click", "browser_fill", "browser_press", "browser_scroll"] {
            let props = &tools.iter().find(|x| x["name"] == t).unwrap()["inputSchema"]["properties"];
            assert!(props["text"].is_object() && props["timeout_ms"].is_object(), "{t}");
        }
    }

    #[test]
    fn wait_needs_a_condition_and_clamps_the_timeout() {
        assert!(wait_limit(&json!({})).is_err());
        assert!(wait_limit(&json!({ "selector": "  " })).is_err());
        assert!(wait_limit(&json!({ "network_idle": false })).is_err());
        assert_eq!(wait_limit(&json!({ "text": "Hola" })).unwrap(), Duration::from_millis(WAIT_DEFAULT_MS));
        assert_eq!(
            wait_limit(&json!({ "url": "/x", "timeout_ms": 120_000 })).unwrap(),
            Duration::from_millis(WAIT_MAX_MS)
        );
        assert_eq!(
            wait_limit(&json!({ "network_idle": true, "timeout_ms": 250 })).unwrap(),
            Duration::from_millis(250)
        );
        assert_eq!(wait_limit(&json!({ "selector": "#a", "timeout_ms": -5 })).unwrap(), Duration::ZERO);
    }

    #[test]
    fn actions_report_what_they_caused() {
        let mut out = vec![text("Clicked @e1 button \"Go\"."), json!({ "pane": 3, "url": "http://x/" })];
        let meta = take_meta(&mut out).unwrap();
        assert_eq!((out.len(), meta["pane"].as_u64()), (1, Some(3)));
        // Sin marca (una acción que no hace esperar), nada que quitar.
        assert!(take_meta(&mut out).is_none());

        let before = json!({ "url": "http://x/" });
        let same = json!({ "url": "http://x/", "busy": false });
        assert_eq!(settle_report(&before, &same, false, false), "");
        let spa = json!({ "url": "http://x/b", "title": "B" });
        assert_eq!(settle_report(&before, &spa, false, false), "The URL is now http://x/b — \"B\".");
        let loaded = settle_report(&before, &json!({ "url": "http://x/", "title": "X" }), true, false);
        assert!(loaded.starts_with("The page loaded http://x/") && loaded.contains("refs"));
        assert!(settle_report(&before, &json!({ "url": "http://x/c" }), true, true).contains("still loading"));
        // Una carga que acabó antes de mirar se sabe por la marca de página nueva.
        assert!(settle_report(&before, &json!({ "url": "http://x/d", "pages": 1 }), false, false)
            .starts_with("The page loaded"));
        let failed = json!({ "url": "http://x/", "errors": ["TypeError: x"], "failed": ["POST /api → 500 (3 ms)"] });
        let r = settle_report(&before, &failed, false, false);
        assert_eq!(r, "New console errors:\n  TypeError: x\nFailed requests:\n  POST /api → 500 (3 ms)");
        let error = json!({ "url": "http://x/", "error": "Could not connect" });
        assert!(settle_report(&before, &error, true, false).contains("could not load"));
    }

    #[test]
    fn waits_after_actions_and_checks() {
        // La página dice si ha empezado a cargar otra; sin Navigation API, lo de siempre.
        assert_eq!(action_watch(&json!({ "nav": true, "inflight": 2 })).grace, START_WAIT);
        assert_eq!(action_watch(&json!({ "nav": false })).grace, QUIET);
        let w = action_watch(&json!({ "nav": null, "inflight": 2 }));
        assert_eq!((w.grace, w.requests, w.inflight), (SETTLE, REQUEST_WAIT, 2));
        assert_eq!(check_interval(Duration::from_micros(300)), CHECK_MIN);
        assert_eq!(check_interval(Duration::from_millis(10)), Duration::from_millis(90));
        assert_eq!(check_interval(Duration::from_millis(500)), CHECK_MAX);
    }

    #[test]
    fn batch_steps_and_looks() {
        assert_eq!(batch_tool("click"), Some("browser_click"));
        assert_eq!(batch_tool(" browser_fill "), Some("browser_fill"));
        assert_eq!(batch_tool("wait"), Some("browser_wait"));
        assert_eq!(batch_tool("eval"), None);
        assert_eq!(batch_tool("browser_batch"), None);
        assert!(wants_look(&json!({})));
        assert!(!wants_look(&json!({ "snapshot": false })));
        let batch = json!({ "pane": 3 });
        let step = json!({ "tool": "click", "text": "OK" });
        assert_eq!(step_args(&step, &batch, false), json!({"pane":3,"text":"OK","snapshot":false,"_batch":true}));
        assert_eq!(step_args(&step, &batch, true), json!({"pane":3,"text":"OK","_batch":true}));
        let quiet = json!({ "snapshot": false, "pane": 4 });
        assert_eq!(step_args(&quiet, &batch, true), json!({"snapshot":false,"pane":4,"_batch":true}));
        assert!(!wants_look(&step_args(&step, &quiet, true)));
        assert_eq!(diagnostics(&json!({"errors":["a","a","b"]})), "New console errors:\n  a ×2\n  b");
        let mut out = vec![text("Clicked.")];
        append(&mut out, "");
        append(&mut out, "Changes on the page:\n@e3 button \"Save\"");
        assert_eq!(texts(&out), "Clicked.\nChanges on the page:\n@e3 button \"Save\"");
        let mut empty = Vec::new();
        append(&mut empty, "x");
        assert_eq!(texts(&empty), "x");
    }

    #[test]
    fn compact_batch_keeps_warnings_and_runs_only_the_requested_final_snapshot() {
        let ask = |tool: &str, a: Value| {
            assert_eq!(a["pane"], 4);
            match tool {
                "browser_fill" => {
                    assert_eq!(a["_batch"], true);
                    assert_eq!(a["snapshot"], false);
                    Ok(vec![text("")])
                },
                "browser_click" => Ok(vec![text("Two buttons match.")]),
                "browser_snapshot" => {
                    assert_eq!(a["filter"], "Saved");
                    Ok(vec![text("Saved!")])
                },
                _ => panic!("unexpected {tool}"),
            }
        };
        let args = json!({"pane":4,"steps":[{"tool":"fill","text":"Name","value":"Ada"},
            {"tool":"click","text":"Save"},{"tool":"snapshot","filter":"Saved"}]});
        assert_eq!(texts(&batch(&ask, &args).unwrap()), "3 steps OK.\n2. Two buttons match.\nSaved!");
        for tool in ["snapshot", "eval", "bad"] {
            let bad = json!({"steps":[{"tool":"click"},{"tool":tool},{"tool":"wait"}]});
            assert!(batch(&|_, _| unreachable!(), &bad).is_err());
        }
    }

    #[test]
    fn screenshot_defaults_to_a_smaller_view_or_a_full_size_crop_in_the_same_pane() {
        let ask = |tool: &str, a: Value| match tool {
            "_browser_rect" => Ok(vec![json!({"pane":5,"rect":[10,20,50,80]})]),
            "browser_screenshot" => Ok(vec![a]),
            _ => panic!("unexpected {tool}"),
        };
        let view = screenshot(&ask, json!({})).unwrap();
        assert_eq!(view[0]["scale"], 0.75);
        assert!(view[0]["rect"].is_null());
        let crop = screenshot(&ask, json!({"ref":"@e4"})).unwrap();
        assert_eq!(crop[0]["scale"], 1.0);
        assert_eq!(crop[0]["pane"], 5);
        assert_eq!(crop[0]["rect"], json!([10, 20, 50, 80]));
        assert_eq!(screenshot(&ask, json!({"scale":1})).unwrap()[0]["scale"], 1.0);
        assert_eq!(screenshot(&ask, json!({"text":"test","scale":0.4})).unwrap()[0]["scale"], 0.4);
    }

    #[test]
    fn batch_reads_the_page_once_and_can_skip_it_even_on_error() {
        let looks = std::cell::Cell::new(0);
        let ask = |tool: &str, a: Value| {
            assert_eq!(a["pane"], 4);
            match tool {
                "browser_fill" => Ok(vec![text("Filled."), json!({"pane":4,"nav":false,"url":"/"})]),
                "_browser_state" => Ok(vec![json!({"url":"/","busy":false})]),
                "_browser_check" => Ok(vec![json!({"pane":4,"ok":true})]),
                "_browser_look" => {
                    looks.set(looks.get() + 1);
                    Ok(vec![json!({"mode":"diff","text":"Saved"})])
                },
                "browser_click" => Err(format!("{RETRY}Missing.")),
                _ => panic!("unexpected {tool}"),
            }
        };
        let mut args =
            json!({"pane":4,"steps":[{"tool":"fill","text":"Name","value":"Ada"},{"tool":"wait","text":"Saved"}]});
        let result = run(&ask, "browser_batch", args.clone()).unwrap();
        assert!(texts(&result).ends_with("Changes:\nSaved"));
        assert_eq!(looks.replace(0), 1);
        args["snapshot"] = false.into();
        assert!(!texts(&batch(&ask, &args).unwrap()).contains("Saved"));
        args["steps"][0] = json!({"tool":"click","timeout_ms":0});
        assert!(batch(&ask, &args).unwrap_err().contains("not run"));
        assert_eq!(looks.get(), 0);
        args["snapshot"] = true.into();
        assert!(batch(&ask, &args).unwrap_err().contains("Missing."));
        assert_eq!(looks.get(), 1);
    }

    #[test]
    fn navigation_failure_stops_a_batch_before_the_next_action() {
        let ask = |tool: &str, _: Value| match tool {
            "browser_navigate" => Ok(vec![json!({"pane":3,"network":2,"console":1})]),
            "_browser_state" => Ok(vec![json!({"pages":1,"url":"/bad","error":"Offline"})]),
            _ => panic!("unexpected {tool}"),
        };
        let args = json!({"snapshot":false,"steps":[{"tool":"navigate","url":"/bad"},{"tool":"click","text":"Buy"}]});
        let error = batch(&ask, &args).unwrap_err();
        assert!(error.contains("Offline") && error.contains("not run"));
    }

    #[test]
    fn explicit_timeout_keeps_waiting_on_an_idle_page() {
        let ask = |_: &str, a: Value| match a["attempt"].as_u64() {
            Some(0) => Err(format!("{GAVE_UP}Not yet.")),
            _ => Ok(vec![text("Ready.")]),
        };
        let timeout = Duration::from_secs(2);
        assert!(ask_ready(&ask, "browser_click", &json!({}), timeout).is_err());
        let (out, _) = ask_ready(&ask, "browser_click", &json!({"timeout_ms":2000}), timeout).unwrap();
        assert_eq!(texts(&out), "Ready.");
    }

    #[test]
    fn elements_that_are_not_coming() {
        assert_eq!(not_coming("No element matches.", Duration::from_millis(20)), "No element matches.");
        assert_eq!(
            not_coming("No element matches.", Duration::from_millis(850)),
            "No element matches. (waited 0.9 s: the page stopped changing)"
        );
    }

    #[test]
    fn clip_and_secs() {
        assert_eq!(clip("hola", 4), "hola");
        assert_eq!(clip("ñandú", 3), "ñan…");
        assert_eq!(secs(Duration::from_millis(1234)), "1.2 s");
        assert_eq!(secs(Duration::from_secs(42)), "42 s");
    }

    #[test]
    fn ancestors_reach_this_process() {
        let me = std::process::id();
        let chain = ancestors(me);
        assert_eq!(chain[0], me);
        #[cfg(unix)]
        let parent = std::os::unix::process::parent_id();
        #[cfg(windows)]
        let parent = ffi::proc::info(me as i32).unwrap().ppid;
        // PID 0 y el init del espacio de procesos nunca son clientes del puente.
        assert_eq!(chain.get(1).copied(), (parent > 1).then_some(parent));
    }
}
