//! El navegador de midterm: un `WKWebView` (el motor de Safari, que ya viene con macOS) como
//! subvista de la ventana, encima de lo que pinta midterm.
//!
//! La vista, su subclase (para los atajos) y su delegado están en `ffi::web`; aquí, lo que se
//! sabe de cada una (error, consola) y qué teclas son de midterm.
//!
//! Lo que pasa en una vista llega a la App como `Event`, por el aviso de `set_notify`.
//!
//! Para los agentes (`crate::mcp`): cada página lleva un script que copia su consola a midterm
//! (`console`), y se puede capturar (`snapshot`) y ejecutar JavaScript en ella (`eval`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use objc2_app_kit::NSView;

/// Lo que cuenta una vista a la App.
#[derive(Debug)]
pub enum Event {
    /// Han cambiado el título, la dirección, la carga o el error (varios seguidos llegan como uno:
    /// ver `WebView::ack`).
    Changed,
    /// La página ha tomado el foco (un clic en ella).
    Focused,
    /// La página quiere abrir otra ventana (`target="_blank"`, `window.open`).
    Popup(String),
}

/// `NSURLErrorCancelled` (otra navegación ha sustituido a esta) y `WebKitErrorFrameLoadInterrupted`
/// (la respuesta era una descarga): no son errores que enseñar.
const IGNORED_ERRORS: [isize; 2] = [-999, 102];

/// Quién recibe los avisos de las vistas (ver `set_notify`).
type Notify = Rc<dyn Fn(usize, Event)>;

struct Shared {
    pane: usize,
    /// El último error de carga, hasta que empieza otra.
    error: RefCell<Option<String>>,
    /// Ya hay un `Changed` en camino que la App no ha atendido.
    pending: Cell<bool>,
    /// Lo último de la consola de la página (ver `CONSOLE_JS`).
    console: RefCell<VecDeque<ConsoleLine>>,
}

/// Un mensaje de la consola de la página: cuándo, su nivel (`log`, `warn`, `error`…, o `page`
/// al cargar otra página) y el texto.
pub struct ConsoleLine {
    pub at: Instant,
    pub level: String,
    pub text: String,
}

/// Mensajes de consola que se guardan por página.
const CONSOLE_MAX: usize = 500;
/// Nombre del manejador al que escribe `CONSOLE_JS`.
const CONSOLE_HANDLER: &str = "midtermConsole";

/// Se inyecta al empezar cada documento: copia a midterm lo que la página escribe en la consola,
/// sus errores sin capturar, las promesas rechazadas sin `catch` y lo que no se ha podido cargar.
const CONSOLE_JS: &str = r#"(() => {
  const h = window.webkit && webkit.messageHandlers && webkit.messageHandlers.midtermConsole;
  if (!h || window.__midtermConsole) return;
  window.__midtermConsole = true;
  const fmt = (v) => {
    if (typeof v === 'string') return v;
    if (v instanceof Error) return v.stack ? `${v.name}: ${v.message}
${v.stack}` : `${v.name}: ${v.message}`;
    if (typeof Element !== 'undefined' && v instanceof Element) return v.outerHTML.slice(0, 300);
    try { const s = JSON.stringify(v); return s === undefined ? String(v) : s; } catch { return String(v); }
  };
  const send = (level, args) => {
    try { h.postMessage(JSON.stringify([level, Array.from(args, fmt).join(' ').slice(0, 4000)])); } catch {}
  };
  for (const level of ['log', 'info', 'warn', 'error', 'debug']) {
    const orig = console[level];
    console[level] = function (...args) { send(level, args); return orig.apply(this, args); };
  }
  addEventListener('error', (e) => {
    const t = e.target;
    if (t && t !== window && (t.src || t.href)) send('error', ['Failed to load', t.src || t.href]);
    // Sin fichero ni detalle: un script de otro origen o lo que ejecuta midterm (`eval`).
    else if (!(e.message === 'Script error.' && !e.filename)) send('error', [e.error || `${e.message} (${e.filename}:${e.lineno})`]);
  }, true);
  addEventListener('unhandledrejection', (e) => send('error', ['Unhandled promise rejection:', e.reason]));
})();"#;

thread_local! {
    /// Las vistas vivas, por su `ffi::web::View::id`.
    static VIEWS: RefCell<HashMap<usize, Rc<Shared>>> = RefCell::new(HashMap::new());
    static NOTIFY: RefCell<Option<Notify>> = const { RefCell::new(None) };
    static READY: Cell<bool> = const { Cell::new(false) };
}

/// Quién recibe lo que pasa en las vistas (`pane`, el panel de la vista). Se llama en el hilo
/// principal, mientras AppKit reparte un evento: debe limitarse a encolar.
pub fn set_notify(f: impl Fn(usize, Event) + 'static) {
    NOTIFY.with(|n| *n.borrow_mut() = Some(Rc::new(f)));
}

/// Lo que llega de `ffi::web`, con la primera vista.
fn listen() {
    if READY.replace(true) {
        return;
    }
    ffi::web::set_key_filter(for_midterm);
    ffi::web::set_handler(on_event);
}

fn on_event(id: usize, ev: ffi::web::Event) {
    use ffi::web::Event as E;
    let s = shared(id);
    match ev {
        E::Started | E::Committed(_) => {
            if let Some(s) = s {
                // La página nueva ha empezado a llegar: se apunta en la consola, para separar lo
                // de cada carga.
                if let E::Committed(url) = ev {
                    s.log("page", url.unwrap_or_default());
                }
                s.error.borrow_mut().take();
            }
            send(id, Event::Changed);
        },
        E::Changed => send(id, Event::Changed),
        E::Failed { code, text } => {
            if IGNORED_ERRORS.contains(&code) {
                return;
            }
            if let Some(s) = s {
                *s.error.borrow_mut() = Some(text);
            }
            send(id, Event::Changed);
        },
        E::Popup(url) => {
            if !url.is_empty() && url != "about:blank" {
                send(id, Event::Popup(url));
            }
        },
        // Un mensaje de `CONSOLE_JS`: `[nivel, texto]` en JSON.
        E::Console(body) => {
            if let (Some(s), Ok((level, text))) = (s, serde_json::from_str::<(String, String)>(&body)) {
                s.log(&level, text);
            }
        },
        E::Focused => send(id, Event::Focused),
    }
}

fn shared(id: usize) -> Option<Rc<Shared>> {
    VIEWS.with(|v| v.borrow().get(&id).cloned())
}

fn send(id: usize, ev: Event) {
    let Some(s) = shared(id) else { return };
    if matches!(ev, Event::Changed) && s.pending.replace(true) {
        return;
    }
    let f = NOTIFY.with(|n| n.borrow().clone());
    if let Some(f) = f {
        f(s.pane, ev);
    }
}

// ───────────────────────── Teclas ─────────────────────────

// ───────────────────────── MidtermWebView ─────────────────────────

#[cfg(test)]
const SHIFT: usize = 1 << 17;
const CTRL: usize = 1 << 18;
const ALT: usize = 1 << 19;
const CMD: usize = 1 << 20;
/// Códigos de tecla (`kVK_…`): ⇥, ⌫, ⌦ y las flechas.
const VK_TAB: u16 = 48;
const VK_DELETE: u16 = 51;
const VK_FORWARD_DELETE: u16 = 117;

/// La tecla es de midterm aunque la página tenga el foco: todo lo que lleva ⌘ salvo editar texto
/// (⌘C, ⌘V, ⌘X, ⌘A, ⌘Z y ⇧⌘Z, y ⌘ con flechas, ⌫ o ⌦), y ⌃⇥ para cambiar de pestaña.
fn for_midterm(flags: usize, code: u16, chars: &str) -> bool {
    let (ctrl, alt, cmd) = (flags & CTRL != 0, flags & ALT != 0, flags & CMD != 0);
    if !cmd {
        return ctrl && code == VK_TAB;
    }
    if ctrl || alt {
        return true;
    }
    if matches!(code, VK_DELETE | VK_FORWARD_DELETE | 123..=126) {
        return false;
    }
    !matches!(chars.to_lowercase().as_str(), "c" | "v" | "x" | "a" | "z")
}

impl Shared {
    fn log(&self, level: &str, text: String) {
        let mut c = self.console.borrow_mut();
        if c.len() >= CONSOLE_MAX {
            c.pop_front();
        }
        c.push_back(ConsoleLine { at: Instant::now(), level: level.to_string(), text });
    }
}

// ───────────────────────── WebView ─────────────────────────

/// Un navegador: la vista de WebKit y lo que se sabe de ella. Al soltarlo se quita de la ventana.
pub struct WebView {
    view: ffi::web::View,
    shared: Rc<Shared>,
    /// El último sitio puesto (en puntos, con la y hacia abajo) y si se ve.
    frame: Cell<[f64; 4]>,
    shown: Cell<bool>,
}

impl WebView {
    /// Crea la vista del panel `pane`, sin poner aún en ninguna ventana. `None` si no se puede
    /// cargar WebKit. `bg`: color de lo que asoma más allá de la página (sRGB).
    pub fn new(pane: usize, bg: [f32; 4]) -> Option<WebView> {
        listen();
        let [r, g, b, _] = bg.map(|v| v as f64);
        let view = ffi::web::View::new([r, g, b], CONSOLE_JS, CONSOLE_HANDLER)?;
        let shared = Rc::new(Shared {
            pane,
            error: RefCell::new(None),
            pending: Cell::new(false),
            console: RefCell::new(VecDeque::new()),
        });
        VIEWS.with(|v| v.borrow_mut().insert(view.id(), shared.clone()));
        Some(WebView { view, shared, frame: Cell::new([0.0; 4]), shown: Cell::new(false) })
    }

    /// La pone en la vista de la ventana `host` (la de winit), en `frame` (puntos, desde arriba a
    /// la izquierda: la vista de winit está volteada).
    pub fn place(&self, host: &NSView, frame: [f64; 4]) {
        if self.frame.get() != frame {
            self.frame.set(frame);
            self.view.set_frame(frame);
        }
        if !self.view.is_in(host) {
            self.view.add_to(host);
        }
        self.shown.set(true);
    }

    /// La quita de la ventana (otra pestaña, plegada, algo encima…); si tenía el foco, se lo da a
    /// midterm. Se quita en vez de esconderla (`setHidden`): escondida dentro de la vista de
    /// winit, WebKit no vuelve a pintar al enseñarla (se queda gris). Fuera de la ventana, la
    /// página deja de pintar y de animarse, como una pestaña de fondo de Safari.
    pub fn hide(&self) {
        if !self.shown.get() {
            return;
        }
        self.unfocus();
        self.shown.set(false);
        self.view.remove();
    }

    pub fn shown(&self) -> bool {
        self.shown.get()
    }

    /// Está en la vista `host` (la ventana de winit).
    pub fn in_host(&self, host: &NSView) -> bool {
        self.view.is_in(host)
    }

    pub fn focused(&self) -> bool {
        self.view.focused()
    }

    /// Le da el foco del teclado (si se ve).
    pub fn focus(&self) {
        if self.shown.get() && !self.focused() {
            self.view.focus();
        }
    }

    /// Si tiene el foco, se lo devuelve a la vista de winit.
    pub fn unfocus(&self) {
        if self.focused() {
            self.view.focus_host();
        }
    }

    pub fn load(&self, url: &str) {
        self.shared.error.borrow_mut().take();
        self.view.load(url);
    }

    /// Recarga. Sin página cargada (falló la primera), vuelve a pedir `url`.
    pub fn reload(&self, url: &str) {
        if self.url().is_none() {
            self.load(url);
            return;
        }
        self.shared.error.borrow_mut().take();
        self.view.reload();
    }

    pub fn stop(&self) {
        self.view.stop();
    }

    pub fn back(&self) {
        self.view.back();
    }

    pub fn forward(&self) {
        self.view.forward();
    }

    pub fn title(&self) -> Option<String> {
        self.view.title().filter(|t| !t.trim().is_empty())
    }

    pub fn url(&self) -> Option<String> {
        self.view.url()
    }

    pub fn loading(&self) -> bool {
        self.view.loading()
    }

    /// Lo cargado, de 0 a 1.
    pub fn progress(&self) -> f64 {
        self.view.progress()
    }

    pub fn can_back(&self) -> bool {
        self.view.can_back()
    }

    pub fn can_forward(&self) -> bool {
        self.view.can_forward()
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.borrow().clone()
    }

    /// La App ha atendido el último `Changed`: el siguiente cambio vuelve a avisar.
    pub fn ack(&self) {
        self.shared.pending.set(false);
    }

    /// Zoom de la página (1 = 100 %).
    pub fn zoom(&self) -> f64 {
        self.view.zoom()
    }

    pub fn set_zoom(&self, z: f64) {
        self.view.set_zoom(z);
    }

    /// Abre el inspector web (el de Safari) junto a la página. false si esta versión de WebKit no
    /// deja.
    pub fn inspect(&self) -> bool {
        self.view.inspect()
    }
}

/// Para los agentes (ver `crate::mcp`).
impl WebView {
    /// Los mensajes de consola guardados, del más viejo al más nuevo; `clear` los vacía.
    pub fn console(&self, clear: bool) -> Vec<ConsoleLine> {
        let mut c = self.shared.console.borrow_mut();
        if clear {
            c.drain(..).collect()
        } else {
            c.iter().map(|l| ConsoleLine { at: l.at, level: l.level.clone(), text: l.text.clone() }).collect()
        }
    }

    /// Captura lo que se ve de la página, en PNG con un píxel por píxel CSS. `done` se llama una
    /// vez, en el hilo principal.
    pub fn snapshot(&self, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        self.view.snapshot(done);
    }

    /// Ejecuta en la página el cuerpo de una función asíncrona (`return`, `await`) y devuelve lo
    /// que devuelva, como texto. Si un cuerpo no es JavaScript válido (`SyntaxError`, que salta
    /// antes de ejecutar nada), prueba el siguiente. `done` se llama una vez, en el hilo principal.
    pub fn eval(&self, bodies: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
        self.view.eval(bodies, done);
    }
}

#[cfg(feature = "bench")]
impl WebView {
    /// Banco: que WebKit pinte aunque la ventana esté tapada (la del banco suele estarlo).
    pub fn ignore_occlusion(&self) {
        self.view.ignore_occlusion();
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        self.unfocus();
        // Al soltar `view` deja de observarse y se quita de la ventana.
        VIEWS.with(|v| v.borrow_mut().remove(&self.view.id()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_for_midterm_and_for_the_page() {
        let k = |flags, code, c| for_midterm(flags, code, c);
        // ⌘T, ⌘W, ⌘R, ⌘L: de midterm.
        assert!(k(CMD, 17, "t") && k(CMD, 13, "w") && k(CMD, 15, "r") && k(CMD, 37, "l"));
        // Editar en la página: copiar, pegar, cortar, todo, deshacer y rehacer.
        assert!(!k(CMD, 8, "c") && !k(CMD, 9, "v") && !k(CMD, 7, "x") && !k(CMD, 0, "a"));
        assert!(!k(CMD, 6, "z") && !k(CMD | SHIFT, 6, "Z"));
        // ⌘ con flechas o ⌫ edita el texto; ⌥⌘ y ⌃⌘ con flechas mueven y redimensionan paneles.
        assert!(!k(CMD, 123, "") && !k(CMD, VK_DELETE, ""));
        assert!(k(CMD | ALT, 123, "") && k(CMD | CTRL, 124, ""));
        // ⌃⇥ cambia de pestaña; el resto sin ⌘ es de la página.
        assert!(k(CTRL, VK_TAB, "\t") && k(CTRL | SHIFT, VK_TAB, "\t"));
        assert!(!k(0, VK_TAB, "\t") && !k(CTRL, 0, "a") && !k(0, 17, "t"));
    }
}
