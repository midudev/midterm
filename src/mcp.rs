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
use std::os::fd::AsFd;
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
/// Lo más que espera `browser_navigate` a que cargue la página (y una acción a la que provoca).
const LOAD_WAIT: Duration = Duration::from_secs(15);
/// Lo que se espera a ver empezar una carga pedida (o una que la página dice haber empezado).
const START_WAIT: Duration = Duration::from_millis(300);
/// Tras una acción de la que no se sabe si carga otra página: lo que se espera a verlo (y, como
/// mucho, a que acaben las peticiones que ha empezado).
const SETTLE: Duration = Duration::from_millis(120);
/// Tras una que no ha empezado a cargar nada: un momento para los errores y peticiones que lance
/// justo después.
const QUIET: Duration = Duration::from_millis(30);
/// Cada cuánto se pregunta por el estado del navegador mientras se espera.
const POLL: Duration = Duration::from_millis(25);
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
const LIST_MAX: usize = 6_000;
const DIFF_MAX: usize = 3_000;
/// Pasos de `browser_batch`.
const BATCH_MAX: usize = 20;
/// Marca de los errores de la página que pueden arreglarse esperando (ver `app/mcppage.js`).
const RETRY: &str = "\u{2}";
/// Marca de los que ya no van a arreglarse: la página lleva un rato sin cambiar.
const GAVE_UP: &str = "\u{3}";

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
output (for example the errors of `npm run dev`). To check or drive a web UI, use the browser_* \
tools on midterm's browser (browser_navigate opens one beside you if needed) instead of launching \
another browser. They are built to need few calls: browser_navigate waits for the page and its \
data and lists its controls with refs like @e3; browser_click, browser_fill, browser_press and \
browser_scroll take a ref, the element's visible text (text: \"Sign in\") or a CSS selector, wait \
for the element to be ready, wait for what they trigger (a page load, requests) and reply with \
what changed on the page (or the new page's controls), so you rarely need browser_snapshot between \
actions. Chain steps you already know (filling a form and submitting it) in one browser_batch call. \
browser_wait for content that arrives later; browser_console and browser_network to debug; \
browser_screenshot to see it (pass an element to capture just that: far fewer tokens); browser_eval \
for anything else. A ref stays valid while its element \
is in the page: after a navigation, or when a tool says a ref is stale, use the new ones.";

/// Sin navegador integrado (Linux, `web::AVAILABLE`): solo los paneles.
const INSTRUCTIONS_NO_BROWSER: &str = "You are running inside midterm, a terminal for working with \
coding agents. Other panes of the same window may hold dev servers or test watchers. Use list_panes \
to see them and read_pane to read a pane's recent commands and output (for example the errors of \
`npm run dev`).";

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
    let pane = json!({ "type": "integer", "description": "Pane id from list_panes." });
    let browser = json!({
        "type": "integer",
        "description": "Browser pane id from list_panes. Default: the browser in your own tab, or the only one open."
    });
    let r#ref = json!({ "type": "string", "description": "Ref of the element from browser_snapshot or an earlier result, like \"@e3\"." });
    let label = json!({
        "type": "string",
        "description": "Instead of a ref, the element's visible text or label, like \"Sign in\" (exact match first, case-insensitive)."
    });
    let ready = json!({ "type": "integer", "description": "How long to wait for the element to exist, show and be enabled, in ms (default 3000)." });
    let selector = json!({
        "type": "string",
        "description": "CSS selector, instead of a ref (the first visible match; it also looks in open shadow roots and same-origin iframes)."
    });
    let ro = json!({ "readOnlyHint": true, "openWorldHint": false });
    let acts = json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true });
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
            "description": "Load a URL in midterm's browser, or reload it, and wait for the page to load (up to 15 s) and for the requests that bring its data. Replies with the page's controls (links, buttons, fields) and their refs, ready for browser_click and browser_fill. With no browser in your tab, opens one beside you without taking the user's focus. Use it after changing code to see the result.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Address to load (`localhost:3000` and `:3000` work). Omit to reload." },
                    "snapshot": { "type": "boolean", "description": "List the page's controls in the reply (default true)." },
                    "pane": browser,
                },
            },
            "annotations": acts,
        },
        {
            "name": "browser_snapshot",
            "description": "Text outline of the page in midterm's browser: URL, title, load errors and the visible content (headings, text, links, buttons, form fields with their values and states, images) indented by structure, including open shadow roots and same-origin iframes. Every control gets a ref like @e3 for browser_click, browser_fill, browser_press, browser_scroll and browser_wait; an element keeps its ref while it stays in the page. With interactive: true, only the controls and the headings and sections around them: the cheapest way to see what you can do. Cheaper than a screenshot for checking content.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": browser,
                    "interactive": { "type": "boolean", "description": "Only the controls (links, buttons, fields, tabs, menu items…) with their refs, and the headings and sections that hold them." },
                    "changes": { "type": "boolean", "description": "Only what changed since your last look at this page (any browser tool's reply counts), and what disappeared." },
                    "selector": { "type": "string", "description": "CSS selector or ref of the element to describe (default: the whole page)." },
                    "html": { "type": "boolean", "description": "Return the element's HTML instead of the outline." },
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_click",
            "description": "Click an element in midterm's browser, by ref, visible text or CSS selector, waiting for it to be ready: scrolls it into view, focuses it and sends the pointer and mouse events of a real click (pointerdown, mousedown, pointerup, mouseup, click). Says if something covers it (a cookie banner, a modal) or if form validation will block a submit. Then waits for what the click triggers (a page load, its requests) and replies with what changed on the page (new or changed controls and text, what disappeared) or the new page's controls, plus the console errors and failed requests it caused.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": r#ref,
                    "text": label,
                    "selector": selector,
                    "double": { "type": "boolean", "description": "Double-click (also sends dblclick)." },
                    "timeout_ms": ready,
                    "pane": browser,
                },
            },
            "annotations": acts,
        },
        {
            "name": "browser_fill",
            "description": "Set the value of a form field in midterm's browser, by ref, label (text) or CSS selector, so that the page's framework notices (React, Vue, Svelte and Angular controlled inputs included): text inputs and textareas, contenteditable editors, <select> (by option value or visible text), and checkboxes, radios and switches (value true or false). Reports when the page changes or rejects the value, and what else changed (like browser_click). With submit: true, then presses Enter (submits the form). To fill several fields, use browser_batch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": r#ref,
                    "text": { "type": "string", "description": "Instead of a ref, the field's label, placeholder or name, like \"Email\"." },
                    "selector": selector,
                    "value": { "type": "string", "description": "Text to put in the field; for a select, the option's value or text; for checkboxes, radios and switches, \"true\" or \"false\"; dates as YYYY-MM-DD." },
                    "clear": { "type": "boolean", "description": "Replace what the field holds (default true); false appends." },
                    "submit": { "type": "boolean", "description": "Press Enter after filling (submits a form)." },
                    "timeout_ms": ready,
                    "pane": browser,
                },
                "required": ["value"],
            },
            "annotations": acts,
        },
        {
            "name": "browser_press",
            "description": "Press a key in midterm's browser, on the focused element or on the one given by ref, text or CSS selector (focused first). Sends keydown, keypress and keyup and, unless the page cancels them, does what the browser does with a real key: types a character, deletes with Backspace and Delete, moves the caret, moves the focus with Tab, submits forms and activates links and buttons with Enter, toggles with Space, closes modal dialogs and popovers with Escape and scrolls with the arrows, Page Up/Down, Home and End. Then reports what changed, like browser_click.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Key name or character, with modifiers joined by +: Enter, Escape, Tab, Shift+Tab, Backspace, Delete, Space, ArrowDown, PageDown, Home, F5, a, Control+a, Meta+Enter." },
                    "ref": r#ref,
                    "text": label,
                    "selector": selector,
                    "timeout_ms": ready,
                    "pane": browser,
                },
                "required": ["key"],
            },
            "annotations": acts,
        },
        {
            "name": "browser_scroll",
            "description": "Scroll in midterm's browser: bring an element into view (ref, text or selector alone), or move the page up, down, to the top, to the bottom or to a y position (with an element too, its own scroll box). The page is the document or, in apps that scroll a box instead, the largest scroll box on screen. Says where it ended and what appeared (infinite lists load more).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": r#ref,
                    "text": label,
                    "selector": selector,
                    "direction": { "type": "string", "enum": ["up", "down", "top", "bottom"], "description": "Where to scroll." },
                    "amount": { "type": "integer", "description": "Pixels for up and down (default 80% of the view)." },
                    "y": { "type": "number", "description": "Scroll to this position instead, in CSS pixels from the top." },
                    "timeout_ms": ready,
                    "pane": browser,
                },
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
        },
        {
            "name": "browser_wait",
            "description": "Wait in midterm's browser until a condition holds, checking every 100 ms: an element is visible (selector or ref), a text is on the page, the URL contains a string, and/or the network is idle (no fetch or XMLHttpRequest in flight for 500 ms and the document loaded). With several, waits for all of them; with gone: true, for the element or text to disappear. Use it instead of sleeping when content arrives after an action. Replies with what changed on the page; on timeout, fails saying what it saw.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector or ref of an element to wait for (until it is visible)." },
                    "text": { "type": "string", "description": "Text to wait for on the page (case-insensitive)." },
                    "url": { "type": "string", "description": "String the page's URL must contain." },
                    "network_idle": { "type": "boolean", "description": "Wait until no fetch or XMLHttpRequest is in flight." },
                    "gone": { "type": "boolean", "description": "Wait for the selector or text to disappear instead." },
                    "timeout_ms": { "type": "integer", "description": "Give up after this many milliseconds (default 5000, max 30000)." },
                    "pane": browser,
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_batch",
            "description": "Run several browser actions in one call, in order, stopping at the first that fails: steps like {\"tool\": \"fill\", \"text\": \"Email\", \"value\": \"ada@example.com\"}, {\"tool\": \"fill\", \"text\": \"Password\", \"value\": \"…\"}, {\"tool\": \"click\", \"text\": \"Sign in\"}, {\"tool\": \"wait\", \"text\": \"Welcome\"}. Each step takes the arguments of browser_<tool> (navigate, click, fill, press, scroll, wait) and waits like it; the reply has one line per step and, at the end, what changed on the page. Use it for steps you already know, like filling and sending a form.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "description": "The actions, at most 20: each an object with `tool` and that tool's arguments.",
                        "items": {
                            "type": "object",
                            "properties": { "tool": { "type": "string", "enum": ["navigate", "click", "fill", "press", "scroll", "wait"] } },
                            "required": ["tool"],
                        },
                    },
                    "pane": browser,
                },
                "required": ["steps"],
            },
            "annotations": acts,
        },
        {
            "name": "browser_screenshot",
            "description": "PNG of the visible part of the page in midterm's browser, at CSS pixel size, or of just one element (ref, text or selector: scrolled into view, with an 8 px margin), which costs far fewer tokens. Works even when the browser pane is not on screen (another tab, folded, covered).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ref": r#ref,
                    "text": label,
                    "selector": selector,
                    "scale": { "type": "number", "description": "Size of the image, from 0.1 to 1 (default 1, one pixel per CSS pixel): smaller costs fewer tokens." },
                    "timeout_ms": ready,
                    "pane": browser,
                },
            },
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
            "name": "browser_network",
            "description": "Requests the page in midterm's browser made with fetch or XMLHttpRequest, oldest first: method, URL (without the origin when it is the page's), status or error and duration, with a line at each page load, then those still in flight. Documents, scripts and images are not listed (the ones that fail show in browser_console).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": browser,
                    "failed_only": { "type": "boolean", "description": "Only failed requests: network errors, cancelled ones and HTTP 4xx/5xx." },
                    "clear": { "type": "boolean", "description": "Empty the list after reading it, to see only new requests next time." },
                },
            },
            "annotations": ro,
        },
        {
            "name": "browser_eval",
            "description": "Run JavaScript in the page in midterm's browser and return the result as JSON (DOM elements as their HTML). Pass an expression (`document.title`) or a function body with `return`; `await` works in both. Use it to read state, or for what the other browser tools do not cover.",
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
                r["instructions"] = instructions().into();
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
    ffi::proc::user_temp_dir().unwrap_or_else(std::env::temp_dir)
}

fn socket_of(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("midterm-{pid}.sock"))
}

/// El socket de la midterm en la que corre este proceso: el de `MIDTERM_SOCKET` o, si el agente
/// no ha pasado la variable, el de su antecesor que sea midterm.
fn find_socket() -> Option<UnixStream> {
    // Solo un socket de tu usuario: sin `XDG_RUNTIME_DIR`, en Linux la carpeta es `/tmp`, y otro
    // usuario podría dejar ahí un `midterm-<pid>.sock` y hacerse pasar por midterm ante el agente.
    let connect = |p: &Path| UnixStream::connect(p).ok().filter(|s| peer(s).is_some());
    if let Some(s) = std::env::var_os(ENV).and_then(|p| connect(Path::new(&p))) {
        return Some(s);
    }
    let dir = temp_dir();
    ancestors(std::process::id()).into_iter().skip(1).find_map(|pid| connect(&socket_of(&dir, pid)))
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
        // `kill` con la señal 0 solo comprueba si el proceso existe.
        let dead = rustix::process::Pid::from_raw(pid)
            .is_some_and(|p| rustix::process::test_kill_process(p) == Err(rustix::io::Errno::SRCH));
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
    match tool {
        "browser_navigate" => navigate(proxy, chain, args),
        "browser_wait" => wait(proxy, chain, &args),
        "browser_batch" => batch(proxy, chain, &args),
        "browser_click" | "browser_fill" | "browser_press" | "browser_scroll" => act(proxy, chain, tool, args),
        "browser_screenshot" => screenshot(proxy, chain, args),
        _ => ask(proxy, chain, tool, args),
    }
}

/// Pide `tool` a la App y lo repite mientras la página diga que su elemento aún no está listo
/// (errores con `RETRY`), hasta `limit` o hasta que la página diga que ha dejado de cambiar
/// (`GAVE_UP`). Devuelve también lo que ha tardado; el error dice si era de esos (el elemento no
/// estaba listo). Cada intento lleva su número (`attempt`): el primero marca el principio.
fn ask_ready(
    proxy: &EventLoopProxy<UserEvent>,
    chain: &[u32],
    tool: &str,
    args: &Value,
    limit: Duration,
) -> Result<(Vec<Value>, Duration), (String, bool)> {
    let since = Instant::now();
    for attempt in 0u64.. {
        let t = Instant::now();
        let mut a = args.clone();
        a["attempt"] = attempt.into();
        match ask(proxy, chain, tool, a) {
            Err(e) if e.starts_with(GAVE_UP) => return Err((not_coming(&e[GAVE_UP.len()..], since.elapsed()), true)),
            Err(e) if e.starts_with(RETRY) => {
                if since.elapsed() >= limit {
                    let mut e = e[RETRY.len()..].to_string();
                    if !limit.is_zero() {
                        e.push_str(&format!(" (waited {} for it)", secs(limit)));
                    }
                    return Err((e, true));
                }
                std::thread::sleep(check_interval(t.elapsed()).min(limit.saturating_sub(since.elapsed())));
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
fn screenshot(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], mut args: Value) -> Outcome {
    let has_target = ["ref", "text", "selector"].iter().any(|k| args[k].as_str().is_some_and(|s| !s.trim().is_empty()));
    if !has_target {
        return ask(proxy, chain, "browser_screenshot", args);
    }
    let (area, _) = ask_ready(proxy, chain, "_browser_rect", &args, ready_limit(&args)).map_err(|(e, _)| e)?;
    let area = area.into_iter().next().unwrap_or_default();
    args["rect"] = area["rect"].clone();
    let mut out = ask(proxy, chain, "browser_screenshot", args)?;
    let r: Vec<f64> = area["rect"].as_array().map(|r| r.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
    if let (Some(what), [_, _, w, h]) = (area["what"].as_str(), r.as_slice()) {
        out.insert(0, text(format!("{what}, {}×{} px with an 8 px margin.", w.round(), h.round())));
    }
    Ok(out)
}

/// Si una herramienta debe añadir lo que se ve después (`_look: false` en los pasos intermedios
/// de `browser_batch`; `snapshot: false` en `browser_navigate`).
fn wants_look(args: &Value) -> bool {
    args["_look"].as_bool() != Some(false) && args["snapshot"].as_bool() != Some(false)
}

/// Lo que ha cambiado en la página desde la última mirada del agente o, si es una página que aún
/// no ha visto, sus controles (`_browser_look`); con `controls`, sus controles siempre (tras un
/// fallo, para acertar a la siguiente). `max`: caracteres.
fn look(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], pane: Option<u64>, max: usize, controls: bool) -> Option<String> {
    let mut q = json!({ "max": max, "mode": if controls { "interactive" } else { "auto" } });
    if let Some(p) = pane {
        q["pane"] = p.into();
    }
    let r = ask(proxy, chain, "_browser_look", q).ok()?.into_iter().next()?;
    let text = r["text"].as_str()?.trim_end();
    if text.is_empty() {
        return None;
    }
    let head = if r["mode"] == "diff" { "Changes on the page:" } else { "On the page:" };
    Some(format!("{head}\n{text}"))
}

/// Añade `note` al texto de la respuesta.
fn append(out: &mut Vec<Value>, note: &str) {
    if note.is_empty() {
        return;
    }
    match out.iter_mut().find(|v| v["type"] == "text") {
        Some(t) => t["text"] = format!("{}\n{note}", t["text"].as_str().unwrap_or("")).into(),
        None => out.push(text(note)),
    }
}

/// La App empieza la carga y dice en qué panel; aquí se espera a que termine (sin ocupar el hilo
/// principal), y a las peticiones con las que la página nueva trae sus datos, para describirla ya
/// completa.
fn navigate(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], args: Value) -> Outcome {
    let look_after = wants_look(&args);
    let started = ask(proxy, chain, "browser_navigate", args)?;
    let started = started.into_iter().next().unwrap_or_default();
    let pane = started["pane"].as_u64().ok_or("No browser pane.")?;
    let extra = json!({ "network": started["network"] });
    let watch = Watch { grace: START_WAIT, requests: REQUEST_WAIT, inflight: started["inflight"].as_u64().unwrap_or(0) };
    let (state, _, busy) = wait_load(proxy, chain, pane, &extra, &watch)?;
    let mut out = vec![text(navigate_report(pane, &state, busy))];
    if look_after && state["error"].is_null() {
        append(&mut out, &look(proxy, chain, Some(pane), LIST_MAX, false).unwrap_or_default());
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
fn wait_load(
    proxy: &EventLoopProxy<UserEvent>,
    chain: &[u32],
    pane: u64,
    extra: &Value,
    w: &Watch,
) -> Result<(Value, bool, bool), String> {
    let since = Instant::now();
    let mut started = false;
    let mut loaded_at = None;
    // Cuándo se vio por última vez una petición en curso: lo que haga la página con su respuesta
    // (pintar los datos, navegar, `pushState`) llega justo después.
    let mut last_request: Option<Duration> = None;
    loop {
        let mut q = extra.clone();
        q["pane"] = pane.into();
        let state = ask(proxy, chain, "_browser_state", q)?.into_iter().next().unwrap_or_default();
        let busy = state["busy"].as_bool().unwrap_or(false);
        started |= busy || state["pages"].as_u64().is_some_and(|n| n > 0);
        let t = since.elapsed();
        if started && busy {
            if t >= LOAD_WAIT {
                return Ok((state, true, true));
            }
            std::thread::sleep(POLL);
            continue;
        }
        let from = *loaded_at.get_or_insert(if started { t } else { Duration::ZERO });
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
fn act(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], tool: &str, args: Value) -> Outcome {
    let look_after = wants_look(&args);
    let (mut out, waited) = match ask_ready(proxy, chain, tool, &args, ready_limit(&args)) {
        Ok(r) => r,
        // Lo que sí hay, para acertar a la próxima sin pedir otro esquema (si es un error de la
        // página: con un elemento que no está, no se ve…).
        Err((mut e, true)) => {
            if let Some(l) = look(proxy, chain, args["pane"].as_u64(), LIST_MAX, true).filter(|_| look_after) {
                e.push_str(&format!("\n{l}"));
            }
            return Err(e);
        },
        Err((e, false)) => return Err(e),
    };
    let Some(before) = take_meta(&mut out) else { return Ok(out) };
    let Some(pane) = before["pane"].as_u64() else { return Ok(out) };
    if waited >= Duration::from_millis(200) {
        append(&mut out, &format!("(It took {} for the element to be ready.)", secs(waited)));
    }
    let extra = json!({ "console": before["console"], "network": before["network"] });
    // Si el navegador ya no está (la acción lo ha cerrado), basta con lo que ha dicho la página.
    let Ok((state, loaded, busy)) = wait_load(proxy, chain, pane, &extra, &action_watch(&before)) else { return Ok(out) };
    append(&mut out, &settle_report(&before, &state, loaded, busy));
    if look_after && !busy {
        let max = if loaded { LIST_MAX } else { DIFF_MAX };
        append(&mut out, &look(proxy, chain, Some(pane), max, false).unwrap_or_default());
    }
    Ok(out)
}

/// `browser_batch`: los pasos uno tras otro, como si fueran llamadas sueltas, hasta el primero que
/// falla. Solo el último (o el que falla) añade lo que se ve después.
fn batch(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], args: &Value) -> Outcome {
    let steps = args["steps"].as_array().filter(|s| !s.is_empty()).ok_or(
        "Pass `steps`, a list like [{\"tool\": \"fill\", \"text\": \"Email\", \"value\": \"…\"}, {\"tool\": \"click\", \"text\": \"Sign in\"}].",
    )?;
    if steps.len() > BATCH_MAX {
        return Err(format!("At most {BATCH_MAX} steps per batch."));
    }
    let mut lines = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let (n, last) = (i + 1, i + 1 == steps.len());
        let name = step["tool"].as_str().unwrap_or("");
        let Some(tool) = batch_tool(name) else {
            lines.push(format!("{n}. Unknown tool `{name}`: use navigate, click, fill, press, scroll or wait."));
            return Err(lines.join("\n"));
        };
        let mut a = step.clone();
        if let Some(o) = a.as_object_mut() {
            o.remove("tool");
            if let (false, Some(p)) = (o.contains_key("pane"), args.get("pane")) {
                o.insert("pane".into(), p.clone());
            }
            o.insert("_look".into(), last.into());
        }
        match run(proxy, chain, tool, a) {
            Ok(out) => lines.push(format!("{n}. {}", texts(&out))),
            Err(e) => {
                lines.push(format!("{n}. Failed: {e}"));
                if !last {
                    lines.push(format!("Steps {}–{} were not run.", n + 1, steps.len()));
                    lines.extend(look(proxy, chain, args["pane"].as_u64(), LIST_MAX, true));
                }
                return Err(lines.join("\n"));
            },
        }
    }
    Ok(vec![text(lines.join("\n"))])
}

/// La herramienta de un paso de `browser_batch` (`click` o `browser_click`).
fn batch_tool(name: &str) -> Option<&'static str> {
    let name = name.trim();
    let name = name.strip_prefix("browser_").unwrap_or(name);
    ["navigate", "click", "fill", "press", "scroll", "wait"]
        .into_iter()
        .find(|t| *t == name)
        .map(|t| match t {
            "navigate" => "browser_navigate",
            "click" => "browser_click",
            "fill" => "browser_fill",
            "press" => "browser_press",
            "scroll" => "browser_scroll",
            _ => "browser_wait",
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
    let url = state["url"].as_str().unwrap_or("");
    let title = state["title"].as_str().map(|t| format!(" — \"{t}\"")).unwrap_or_default();
    if let Some(e) = state["error"].as_str() {
        out.push(format!("The page could not load {url}: {e}"));
    } else if busy {
        out.push(format!("The page is still loading {url} after {} s.", LOAD_WAIT.as_secs()));
    } else if loaded {
        out.push(format!("The page loaded {url}{title}: refs from earlier snapshots no longer work."));
    } else if url != before["url"].as_str().unwrap_or("") {
        out.push(format!("The URL is now {url}{title}."));
    }
    let list = |k: &str| -> Vec<String> {
        let items = state[k].as_array().map(Vec::as_slice).unwrap_or_default();
        items.iter().filter_map(Value::as_str).map(|s| format!("  {s}")).collect()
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
fn wait(proxy: &EventLoopProxy<UserEvent>, chain: &[u32], args: &Value) -> Outcome {
    let limit = wait_limit(args)?;
    let since = Instant::now();
    let mut q = args.clone();
    loop {
        let t = Instant::now();
        let r = ask(proxy, chain, "_browser_check", q.clone())?.into_iter().next().unwrap_or_default();
        let cost = t.elapsed();
        if let Some(p) = r["pane"].as_u64() {
            q["pane"] = p.into();
        }
        let info = r["info"].as_str().unwrap_or("");
        if r["ok"].as_bool() == Some(true) {
            let mut out = vec![text(format!("Done after {}: {info}.", secs(since.elapsed())))];
            if wants_look(args) {
                append(&mut out, &look(proxy, chain, r["pane"].as_u64(), DIFF_MAX, false).unwrap_or_default());
            }
            return Ok(out);
        }
        if since.elapsed() >= limit {
            let mut e = format!("Timed out after {}: {info}.", secs(limit));
            if let Some(l) = look(proxy, chain, r["pane"].as_u64(), LIST_MAX, true).filter(|_| wants_look(args)) {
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
    let (uid, pid) = ffi::proc::peer(s.as_fd())?;
    (uid == rustix::process::getuid().as_raw()).then_some(pid)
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
    ffi::proc::info(pid as i32).map(|info| info.ppid)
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

        let r = handle(&json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }), true, |_, _| unreachable!()).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn tool_schemas_are_consistent() {
        let tools = all_tools();
        let tools = tools.as_array().unwrap();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for n in ["browser_click", "browser_fill", "browser_press", "browser_scroll", "browser_wait", "browser_network", "browser_batch"] {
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
                assert!(p["type"].is_string() && p["description"].is_string(), "{name}.{k}");
            }
            assert!(t["annotations"]["readOnlyHint"].is_boolean(), "{name}");
        }
        // El modo compacto del esquema y los elementos por referencia.
        let snap = tools.iter().find(|t| t["name"] == "browser_snapshot").unwrap();
        assert_eq!(snap["inputSchema"]["properties"]["interactive"]["type"], "boolean");
        let click = tools.iter().find(|t| t["name"] == "browser_click").unwrap();
        assert!(click["inputSchema"]["properties"]["ref"].is_object() && click["inputSchema"]["properties"]["selector"].is_object());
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
        assert_eq!(wait_limit(&json!({ "url": "/x", "timeout_ms": 120_000 })).unwrap(), Duration::from_millis(WAIT_MAX_MS));
        assert_eq!(wait_limit(&json!({ "network_idle": true, "timeout_ms": 250 })).unwrap(), Duration::from_millis(250));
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
        assert!(settle_report(&before, &json!({ "url": "http://x/d", "pages": 1 }), false, false).starts_with("The page loaded"));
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
        assert!(!wants_look(&json!({ "_look": false })));
        assert!(!wants_look(&json!({ "snapshot": false })));
        let mut out = vec![text("Clicked.")];
        append(&mut out, "");
        append(&mut out, "Changes on the page:\n@e3 button \"Save\"");
        assert_eq!(texts(&out), "Clicked.\nChanges on the page:\n@e3 button \"Save\"");
        let mut empty = Vec::new();
        append(&mut empty, "x");
        assert_eq!(texts(&empty), "x");
    }

    #[test]
    fn elements_that_are_not_coming() {
        assert_eq!(not_coming("No element matches.", Duration::from_millis(20)), "No element matches.");
        assert_eq!(not_coming("No element matches.", Duration::from_millis(850)), "No element matches. (waited 0.9 s: the page stopped changing)");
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
        // SAFETY: getppid no falla.
        assert_eq!(chain.get(1).copied(), Some(std::os::unix::process::parent_id()));
    }
}
