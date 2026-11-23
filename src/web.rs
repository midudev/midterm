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
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use objc2_app_kit::NSView;
use serde::Deserialize;

/// Datos recogidos por el selector visual «Apunta y pide» (Click-to-Prompt) en la página.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PickPayload {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub viewport_w: f64,
    #[serde(default)]
    pub viewport_h: f64,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub w: f64,
    #[serde(default)]
    pub h: f64,
    #[serde(default)]
    pub styles: String,
}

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
    /// El usuario ha seleccionado un elemento o área con «Apunta y pide».
    Picked(PickPayload),
    /// El usuario ha cancelado el selector visual (Esc).
    PickCancelled,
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
/// sus errores sin capturar, las promesas rechazadas sin `catch`, lo que no se ha podido cargar
/// y sustituye el icono `[?]` de WebKit en imágenes rotas por un marcador discreto.
const CONSOLE_JS: &str = r#"(() => {
  const h = window.webkit && webkit.messageHandlers && webkit.messageHandlers.midtermConsole;
  if (!window.__midtermConsole) {
    window.__midtermConsole = true;
    if (h) {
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
    }
  }
  if (window.__midtermImgFallback) return;
  window.__midtermImgFallback = true;
  const STYLE_ID = '__midterm_img_fallback_css';
  const ATTR = 'data-midterm-broken-img';
  const TITLE_ATTR = 'data-midterm-img-title';
  const ensureStyle = () => {
    if (document.getElementById(STYLE_ID)) return;
    const s = document.createElement('style');
    s.id = STYLE_ID;
    s.textContent = `img[${ATTR}="1"]{` +
      `content:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1 1'/%3E")!important;` +
      `background-color:rgba(128,128,128,0.12)!important;` +
      `background-image:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%238e96a4' stroke-width='1.75' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='M10.4 3H19a2 2 0 0 1 2 2v8.6'/%3E%3Cpath d='M21 15l-3.1-3.1a2 2 0 0 0-2.8 0l-.6.6'/%3E%3Cpath d='M3 5a2 2 0 0 1 2-2'/%3E%3Cpath d='M3 8v11a2 2 0 0 0 2 2h11'/%3E%3Cpath d='M3 16l4-4a2 2 0 0 1 2.8 0L16 18'/%3E%3Cline x1='2' y1='2' x2='22' y2='22'/%3E%3C/svg%3E")!important;` +
      `background-repeat:no-repeat!important;` +
      `background-position:center!important;` +
      `background-size:min(46%,24px) min(46%,24px)!important;` +
      `box-shadow:inset 0 0 0 1px rgba(128,128,128,0.22)!important;` +
      `box-sizing:border-box!important;` +
      `color:transparent!important;` +
      `}`;
    (document.head || document.documentElement).appendChild(s);
  };
  const mark = (img) => {
    if (!img || img.tagName !== 'IMG') return;
    const src = img.currentSrc || img.getAttribute('src') || img.getAttribute('srcset');
    if (!src) return;
    ensureStyle();
    img.setAttribute(ATTR, '1');
    if (!img.hasAttribute('title')) {
      const tip = img.alt ? `${img.alt} (${src})` : src;
      img.setAttribute('title', tip);
      img.setAttribute(TITLE_ATTR, '1');
    }
  };
  const clear = (img) => {
    if (!img || img.tagName !== 'IMG' || !img.hasAttribute(ATTR)) return;
    img.removeAttribute(ATTR);
    if (img.hasAttribute(TITLE_ATTR)) {
      img.removeAttribute('title');
      img.removeAttribute(TITLE_ATTR);
    }
  };
  const scan = () => {
    for (const img of document.querySelectorAll('img')) {
      if (img.complete && img.naturalWidth === 0) mark(img);
    }
  };
  addEventListener('error', (e) => {
    if (e.target && e.target.tagName === 'IMG') mark(e.target);
  }, true);
  addEventListener('load', (e) => {
    if (e.target && e.target.tagName === 'IMG') clear(e.target);
  }, true);
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', scan, { once: true });
  else scan();
  addEventListener('load', scan, { once: true });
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
            if let Ok((level, text)) = serde_json::from_str::<(String, String)>(&body) {
                if level == "__midterm_pick" {
                    if let Ok(payload) = serde_json::from_str::<PickPayload>(&text) {
                        send(id, Event::Picked(payload));
                    }
                    return;
                }
                if level == "__midterm_pick_cancel" {
                    send(id, Event::PickCancelled);
                    return;
                }
                if let Some(s) = s {
                    s.log(&level, text);
                }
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

    /// Activa el selector visual «Apunta y pide» sobre la página.
    pub fn start_picker(&self) {
        self.eval(vec![PICKER_START_JS.to_owned()], |_| {});
    }

    /// Desactiva el selector visual si estaba abierto.
    pub fn stop_picker(&self) {
        self.eval(vec![PICKER_STOP_JS.to_owned()], |_| {});
    }
}

/// Formatea los datos de «Apunta y pide» en un bloque listo para enviar al agente.
pub fn format_pick_prompt(p: &PickPayload, screenshot: Option<&Path>) -> String {
    let mut out = format!("[Click-to-Prompt · {}]\n", p.url);
    if !p.note.trim().is_empty() {
        out.push_str(&format!("Nota: {}\n", p.note.trim()));
    }
    if !p.selector.is_empty() {
        out.push_str(&format!("- Selector: `{}` (`<{}>`)\n", p.selector, p.tag.to_lowercase()));
    }
    if !p.text.trim().is_empty() {
        out.push_str(&format!("- Texto: \"{}\"\n", p.text.trim()));
    }
    out.push_str(&format!(
        "- Viewport: {}x{} | Área: x={}, y={}, {}x{}px\n",
        p.viewport_w.round() as i32,
        p.viewport_h.round() as i32,
        p.x.round() as i32,
        p.y.round() as i32,
        p.w.round() as i32,
        p.h.round() as i32,
    ));
    if !p.styles.is_empty() {
        out.push_str(&format!("- Estilos: {}\n", p.styles));
    }
    if let Some(path) = screenshot {
        out.push_str(&format!("- Captura recortada: `{}`\n", path.display()));
    }
    out
}

const PICKER_STOP_JS: &str = r#"if (window.__midtermPickerCleanup) { window.__midtermPickerCleanup(); } return "ok";"#;

const PICKER_START_JS: &str = r#"
if (window.__midtermPickerCleanup) { window.__midtermPickerCleanup(); }
const send = (lvl, txt) => {
  const h = window.webkit && webkit.messageHandlers && webkit.messageHandlers.midtermConsole;
  if (h) h.postMessage(JSON.stringify([lvl, txt]));
};
const root = document.createElement('div');
root.id = '__midterm_picker_root';
root.style.cssText = 'position:fixed;inset:0;z-index:2147483647;cursor:crosshair;user-select:none;font-family:-apple-system,BlinkMacSystemFont,sans-serif;';
const box = document.createElement('div');
box.style.cssText = 'position:fixed;pointer-events:none;border:2px solid #52a9ff;background:rgba(82,169,255,0.14);border-radius:4px;display:none;box-sizing:border-box;';
const tag = document.createElement('div');
tag.style.cssText = 'position:fixed;pointer-events:none;background:#111;color:#fff;font-size:11px;padding:3px 7px;border-radius:4px;border:1px solid rgba(255,255,255,0.15);display:none;white-space:nowrap;';
root.appendChild(box);
root.appendChild(tag);
document.documentElement.appendChild(root);

const cssSelector = (el) => {
  if (!el || el.nodeType !== 1) return '';
  if (el.id) return '#' + CSS.escape(el.id);
  const tid = el.getAttribute('data-testid');
  if (tid) return `[data-testid="${tid}"]`;
  const parts = [];
  let cur = el;
  while (cur && cur.nodeType === 1 && parts.length < 4) {
    let s = cur.tagName.toLowerCase();
    if (cur.id) { parts.unshift('#' + CSS.escape(cur.id)); break; }
    const cls = Array.from(cur.classList || []).filter(c => c.length < 32).slice(0, 2);
    if (cls.length) s += '.' + cls.map(c => CSS.escape(c)).join('.');
    parts.unshift(s);
    cur = cur.parentElement;
  }
  return parts.join(' > ');
};

const pickStyles = (el) => {
  if (!el) return '';
  const cs = getComputedStyle(el);
  const keys = ['display','position','fontSize','color','backgroundColor','padding','margin','gap','zIndex','overflow'];
  return keys.map(k => `${k}=${cs[k]}`).filter(s => !s.endsWith('=auto') && !s.endsWith('=0px') && !s.endsWith('=normal')).join(', ');
};

let dragging = null, hovered = null, popover = null;

const elementAt = (x, y) => {
  root.style.pointerEvents = 'none';
  const el = document.elementFromPoint(x, y);
  root.style.pointerEvents = 'auto';
  return el;
};

const cleanup = () => {
  document.removeEventListener('keydown', onKey, true);
  root.remove();
  delete window.__midtermPickerCleanup;
};
window.__midtermPickerCleanup = cleanup;

const openPopover = (rect, el) => {
  if (popover) popover.remove();
  popover = document.createElement('div');
  const px = Math.min(Math.max(8, rect.left), Math.max(8, innerWidth - 310));
  const py = rect.bottom + 8 + 70 < innerHeight ? rect.bottom + 8 : Math.max(8, rect.top - 78);
  popover.style.cssText = `position:fixed;left:${px}px;top:${py}px;width:300px;background:#141414;color:#fff;border:1px solid #52a9ff;border-radius:8px;padding:8px;box-shadow:0 10px 30px rgba(0,0,0,0.45);cursor:default;`;
  const inp = document.createElement('input');
  inp.placeholder = 'Nota para el agente… (Enter enviar, Esc cancelar)';
  inp.style.cssText = 'width:100%;box-sizing:border-box;background:#1f1f1f;color:#fff;border:1px solid #333;border-radius:5px;padding:6px 8px;font-size:12px;outline:none;';
  popover.appendChild(inp);
  root.appendChild(popover);
  inp.focus();
  inp.addEventListener('keydown', (ev) => {
    ev.stopPropagation();
    if (ev.key === 'Escape') { cleanup(); send('__midterm_pick_cancel', ''); return; }
    if (ev.key === 'Enter') {
      const payload = {
        url: location.href,
        selector: cssSelector(el),
        tag: el ? el.tagName : 'region',
        text: el ? (el.innerText || el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 240) : '',
        note: inp.value.trim(),
        viewport_w: innerWidth,
        viewport_h: innerHeight,
        x: Math.max(0, rect.left),
        y: Math.max(0, rect.top),
        w: Math.max(1, rect.width),
        h: Math.max(1, rect.height),
        styles: pickStyles(el),
      };
      cleanup();
      requestAnimationFrame(() => send('__midterm_pick', JSON.stringify(payload)));
    }
  });
};

const onKey = (ev) => {
  if (ev.key === 'Escape') {
    ev.preventDefault();
    cleanup();
    send('__midterm_pick_cancel', '');
  }
};
document.addEventListener('keydown', onKey, true);

root.addEventListener('mousemove', (ev) => {
  if (popover) return;
  if (dragging) {
    const x = Math.min(dragging.x, ev.clientX), y = Math.min(dragging.y, ev.clientY);
    const w = Math.abs(ev.clientX - dragging.x), h = Math.abs(ev.clientY - dragging.y);
    box.style.display = 'block';
    box.style.left = x + 'px'; box.style.top = y + 'px'; box.style.width = w + 'px'; box.style.height = h + 'px';
    tag.style.display = 'block';
    tag.textContent = `${Math.round(w)}×${Math.round(h)}`;
    tag.style.left = x + 'px'; tag.style.top = Math.max(4, y - 24) + 'px';
    return;
  }
  const el = elementAt(ev.clientX, ev.clientY);
  hovered = el;
  if (!el) return;
  const r = el.getBoundingClientRect();
  box.style.display = 'block';
  box.style.left = r.left + 'px'; box.style.top = r.top + 'px'; box.style.width = r.width + 'px'; box.style.height = r.height + 'px';
  tag.style.display = 'block';
  tag.textContent = `${cssSelector(el)} · ${Math.round(r.width)}×${Math.round(r.height)}`;
  tag.style.left = Math.max(4, r.left) + 'px'; tag.style.top = Math.max(4, r.top - 24) + 'px';
});

root.addEventListener('mousedown', (ev) => {
  if (popover && popover.contains(ev.target)) return;
  dragging = { x: ev.clientX, y: ev.clientY };
});

root.addEventListener('mouseup', (ev) => {
  if (!dragging) return;
  const d = dragging; dragging = null;
  const w = Math.abs(ev.clientX - d.x), h = Math.abs(ev.clientY - d.y);
  if (w > 8 && h > 8) {
    const rect = { left: Math.min(d.x, ev.clientX), top: Math.min(d.y, ev.clientY), width: w, height: h, bottom: Math.max(d.y, ev.clientY) };
    const el = elementAt(rect.left + w / 2, rect.top + h / 2);
    openPopover(rect, el);
  } else {
    const el = hovered || elementAt(ev.clientX, ev.clientY);
    if (!el) return;
    const r = el.getBoundingClientRect();
    openPopover(r, el);
  }
});
return "ok";
"#;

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

    #[test]
    fn formats_click_to_prompt_payload() {
        let p = PickPayload {
            url: "http://localhost:3000/".into(),
            selector: "header > button.cta".into(),
            tag: "BUTTON".into(),
            text: "Empezar".into(),
            note: "se solapa en móvil".into(),
            viewport_w: 390.0,
            viewport_h: 844.0,
            x: 20.0,
            y: 12.0,
            w: 140.0,
            h: 40.0,
            styles: "display=flex, fontSize=14px".into(),
        };
        let out = format_pick_prompt(&p, Some(Path::new("/tmp/pick.png")));
        assert!(out.contains("se solapa en móvil"));
        assert!(out.contains("header > button.cta"));
        assert!(out.contains("390x844"));
        assert!(out.contains("/tmp/pick.png"));
    }
}
