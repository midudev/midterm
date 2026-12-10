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

use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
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
    /// Mensajes de consola apuntados desde que existe la vista (para `console_since`).
    logged: Cell<u64>,
    /// Las últimas peticiones de la página y las marcas de página nueva (ver `CONSOLE_JS`).
    network: RefCell<VecDeque<NetLine>>,
    /// Las que siguen sin respuesta, por su número en la página.
    inflight: RefCell<BTreeMap<u64, NetPending>>,
    /// Entradas de `network` apuntadas desde que existe la vista (para `network_since`).
    requests: Cell<u64>,
    /// La primera referencia `@eN` libre para el próximo esquema (ver `app/mcppage.js`): siguen
    /// contando entre páginas para que una referencia vieja nunca señale a otro elemento.
    refs: Rc<Cell<u64>>,
    /// El color de fondo de la página, si se sabe (ver `BG_LEVEL`).
    bg: Cell<Option<[f32; 4]>>,
}

/// Un mensaje de la consola de la página: cuándo, su nivel (`log`, `warn`, `error`…, o `page`
/// al cargar otra página) y el texto.
#[derive(Clone)]
pub struct ConsoleLine {
    pub at: Instant,
    pub level: String,
    pub text: String,
}

/// Una petición de la página (`fetch` o `XMLHttpRequest`) ya acabada, o la marca de otra página
/// (`kind == "page"`, con su dirección en `url`).
#[derive(Clone, Debug, PartialEq)]
pub struct NetLine {
    pub at: Instant,
    /// `fetch`, `xhr` o `page`.
    pub kind: String,
    pub method: String,
    pub url: String,
    /// 0 sin respuesta (fallo de red, cancelada) o con una opaca (`no-cors`).
    pub status: u16,
    pub ms: u64,
    /// Por qué no hubo respuesta.
    pub error: String,
}

impl NetLine {
    pub fn page(&self) -> bool {
        self.kind == "page"
    }

    pub fn failed(&self) -> bool {
        !self.page() && (self.status >= 400 || !self.error.is_empty())
    }
}

/// Una petición que aún no ha acabado.
#[derive(Clone, Debug)]
pub struct NetPending {
    pub since: Instant,
    pub kind: String,
    pub method: String,
    pub url: String,
}

/// Lo que manda `CONSOLE_JS` de cada petición, al empezar (`start`) y al acabar (`end`).
#[derive(Deserialize)]
struct NetMsg {
    ev: String,
    id: u64,
    #[serde(default)]
    k: String,
    #[serde(default)]
    m: String,
    #[serde(default)]
    u: String,
    #[serde(default)]
    s: u16,
    #[serde(default)]
    ms: u64,
    #[serde(default)]
    e: String,
}

/// Mensajes de consola que se guardan por página.
const CONSOLE_MAX: usize = 500;
/// Peticiones que se guardan (y en curso que se siguen).
const NET_MAX: usize = 300;
/// Nivel con el que `CONSOLE_JS` manda las peticiones.
const NET_LEVEL: &str = "__midterm_net";
/// Nivel con el que `CONSOLE_JS` manda el color de fondo de la página (ver `page_color`).
const BG_LEVEL: &str = "__midterm_bg";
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
  // El color de fondo de la página (`WebView::page_color`), al cargar y cada vez que cambia: el
  // de `html` o, si no tiene, el de `body`; vacío si es una imagen o un degradado, o si no tiene
  // ninguno y el lienzo del sistema puede ser oscuro.
  if (h && !window.__midtermBg) {
    Object.defineProperty(window, '__midtermBg', { value: true });
    let last = null;
    const none = (c) => !c || c === 'transparent' || /^rgba\(.*,\s*0\)$/.test(c);
    const pick = () => {
      let c = location.href === 'about:blank' ? '' : 'rgb(255, 255, 255)';
      if (c) for (const el of [document.documentElement, document.body]) {
        if (!el) continue;
        const st = getComputedStyle(el);
        if (st.backgroundImage && st.backgroundImage !== 'none') { c = ''; break; }
        if (!none(st.backgroundColor)) { c = st.backgroundColor; break; }
        if (el === document.documentElement && /dark/.test(st.colorScheme || '') && matchMedia('(prefers-color-scheme: dark)').matches) { c = ''; break; }
      }
      if (c !== last) { last = c; try { h.postMessage(JSON.stringify(['__midterm_bg', c])); } catch {} }
    };
    const watch = () => {
      pick();
      const mo = new MutationObserver(pick);
      for (const el of [document.documentElement, document.body]) if (el) mo.observe(el, { attributes: true, attributeFilter: ['class', 'style', 'data-theme'] });
      matchMedia('(prefers-color-scheme: dark)').addEventListener('change', pick);
      addEventListener('load', pick, { once: true });
    };
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', watch, { once: true });
    else watch();
  }
  // Las peticiones de la página (`fetch` y `XMLHttpRequest`): a midterm (`browser_network`) y, en
  // `__midtermNet`, las que siguen en curso (`browser_wait` con `network_idle`).
  if (!window.__midtermNet) {
    const N = { inflight: 0, last: performance.now(), active: new Map(), id: 0 };
    Object.defineProperty(window, '__midtermNet', { value: N });
    const post = (o) => { if (h) try { h.postMessage(JSON.stringify(['__midterm_net', JSON.stringify(o)])); } catch {} };
    // Recortadas antes de nada: un `fetch` de una URL `data:` de varios MB no debe cruzar a midterm
    // (ni pasar por `new URL`).
    const cut = (s, n) => (s.length > n ? s.slice(0, n) + '…' : s);
    const abs = (u) => {
      u = String(u);
      if (u.startsWith('data:')) return cut(u.slice(0, u.indexOf(',') + 1), 100) + `… (${u.length} chars)`;
      try { return cut(new URL(cut(u, 4000), location.href).href, 2000); } catch { return cut(u, 2000); }
    };
    const why = (e) => cut(e && e.name === 'AbortError' ? 'aborted' : String((e && e.message) || e), 500);
    const begin = (k, m, u) => {
      const id = ++N.id;
      N.inflight++;
      N.last = performance.now();
      N.active.set(id, { k, m, u, t: N.last });
      post({ ev: 'start', id, k, m, u });
      return id;
    };
    const end = (id, s, e) => {
      const r = N.active.get(id);
      if (!r) return;
      N.active.delete(id);
      N.inflight = Math.max(0, N.inflight - 1);
      N.last = performance.now();
      post({ ev: 'end', id, k: r.k, m: r.m, u: r.u, s: s || 0, ms: Math.round(N.last - r.t), e: e || '' });
    };
    const of = window.fetch;
    if (of) {
      window.fetch = function (input, init) {
        let m = 'GET', u = '';
        try {
          m = String((init && init.method) || (input && typeof input === 'object' && input.method) || 'GET').toUpperCase();
          u = abs(typeof input === 'string' ? input : input instanceof URL ? input.href : (input && input.url) || input);
        } catch {}
        const id = begin('fetch', m, u);
        let p;
        try { p = of.apply(this, arguments); } catch (e) { end(id, 0, why(e)); throw e; }
        Promise.resolve(p).then((r) => end(id, r && r.status, ''), (e) => end(id, 0, why(e)));
        return p;
      };
    }
    const X = window.XMLHttpRequest && XMLHttpRequest.prototype;
    if (X) {
      const req = new WeakMap();
      const open = X.open, send = X.send;
      X.open = function (m, u) {
        try { req.set(this, { m: String(m || 'GET').toUpperCase(), u: abs(u) }); } catch {}
        return open.apply(this, arguments);
      };
      X.send = function () {
        const r = req.get(this) || { m: 'GET', u: '' };
        const id = begin('xhr', r.m, r.u);
        let e = '';
        this.addEventListener('error', () => { e = 'network error'; });
        this.addEventListener('abort', () => { e = 'aborted'; });
        this.addEventListener('timeout', () => { e = 'timeout'; });
        this.addEventListener('loadend', () => end(id, this.status, e));
        try { return send.apply(this, arguments); } catch (x) { end(id, 0, why(x)); throw x; }
      };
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
                    let url = url.unwrap_or_default();
                    s.net_page(&url);
                    s.log("page", url);
                    s.bg.set(None);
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
                if level == NET_LEVEL {
                    if let Some(s) = s {
                        s.net(&text);
                    }
                    return;
                }
                if level == BG_LEVEL {
                    if let Some(s) = s {
                        s.bg.set(css_rgb(&text));
                    }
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

/// `rgb(r, g, b)` (o `rgba` opaco), como lo da `getComputedStyle`, de 0 a 1.
fn css_rgb(s: &str) -> Option<[f32; 4]> {
    let inner = s.trim().strip_prefix("rgba(").or_else(|| s.trim().strip_prefix("rgb("))?.strip_suffix(')')?;
    let v: Vec<f32> = inner.split([',', ' ', '/']).filter(|p| !p.is_empty()).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    match v[..] {
        [r, g, b] => Some([r / 255.0, g / 255.0, b / 255.0, 1.0]),
        [r, g, b, a] if a > 0.99 => Some([r / 255.0, g / 255.0, b / 255.0, 1.0]),
        _ => None,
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
        return (ctrl || alt) && code == VK_TAB;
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
    fn new(pane: usize) -> Shared {
        Shared {
            pane,
            error: RefCell::new(None),
            pending: Cell::new(false),
            console: RefCell::new(VecDeque::new()),
            logged: Cell::new(0),
            network: RefCell::new(VecDeque::new()),
            inflight: RefCell::new(BTreeMap::new()),
            requests: Cell::new(0),
            refs: Rc::new(Cell::new(0)),
            bg: Cell::new(None),
        }
    }

    fn log(&self, level: &str, text: String) {
        let mut c = self.console.borrow_mut();
        if c.len() >= CONSOLE_MAX {
            c.pop_front();
        }
        c.push_back(ConsoleLine { at: Instant::now(), level: level.to_string(), text });
        self.logged.set(self.logged.get() + 1);
    }

    fn push_net(&self, line: NetLine) {
        let mut n = self.network.borrow_mut();
        if n.len() >= NET_MAX {
            n.pop_front();
        }
        n.push_back(line);
        self.requests.set(self.requests.get() + 1);
    }

    /// Un mensaje de red de `CONSOLE_JS` (JSON de `NetMsg`).
    fn net(&self, body: &str) {
        let Ok(m) = serde_json::from_str::<NetMsg>(body) else { return };
        if m.ev == "start" {
            let mut p = self.inflight.borrow_mut();
            if p.len() < NET_MAX {
                p.insert(m.id, NetPending { since: Instant::now(), kind: m.k, method: m.m, url: m.u });
            }
            return;
        }
        let started = self.inflight.borrow_mut().remove(&m.id);
        let (kind, method, url) = match started {
            Some(p) if m.u.is_empty() => (p.kind, p.method, p.url),
            _ => (m.k, m.m, m.u),
        };
        self.push_net(NetLine { at: Instant::now(), kind, method, url, status: m.s, ms: m.ms, error: m.e });
    }

    /// Ha empezado otra página: lo que seguía en curso ya no acabará.
    fn net_page(&self, url: &str) {
        let left = std::mem::take(&mut *self.inflight.borrow_mut());
        for p in left.into_values() {
            let ms = p.since.elapsed().as_millis() as u64;
            let error = "unfinished: the page changed".to_string();
            self.push_net(NetLine { at: Instant::now(), kind: p.kind, method: p.method, url: p.url, status: 0, ms, error });
        }
        let at = Instant::now();
        let mark = NetLine { at, kind: "page".into(), method: String::new(), url: url.into(), status: 0, ms: 0, error: String::new() };
        self.push_net(mark);
    }
}

/// Lo de `q` apuntado después de `mark` (cuando `total` lo apuntado hasta ahora), lo que siga ahí.
fn since<T: Clone>(q: &VecDeque<T>, total: u64, mark: u64) -> Vec<T> {
    let n = (total.saturating_sub(mark) as usize).min(q.len());
    q.iter().skip(q.len() - n).cloned().collect()
}

// ───────────────────────── WebView ─────────────────────────

/// Algo que tapa una página desde encima: su caja (en puntos de la ventana) y el radio de sus
/// esquinas.
pub type Hole = ([f64; 4], f64);

/// Cuánto más allá del borde derecho de la ventana se aparca una página (`WebView::park`), en
/// puntos.
const PARK_GAP: f64 = 64.0;

/// Color de fondo por defecto del navegador (negro): evita destellos blancos al abrirlo o
/// mientras carga la página.
pub const DEFAULT_BG: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Un navegador: la vista de WebKit y lo que se sabe de ella. Al soltarlo se quita de la ventana.
pub struct WebView {
    view: ffi::web::View,
    shared: Rc<Shared>,
    /// El último sitio puesto (en puntos, con la y hacia abajo) y si se ve.
    frame: Cell<[f64; 4]>,
    shown: Cell<bool>,
    /// Aparcada: en la ventana pero fuera de su borde (`park`).
    parked: Cell<bool>,
    /// Hasta cuándo la usa un agente (`drive`).
    driven: Cell<Option<Instant>>,
    /// Su opacidad (`set_alpha`).
    alpha: Cell<f32>,
    /// Lo último que se le recortó (`set_holes`) y con qué sitio.
    holes: RefCell<([f64; 4], Vec<Hole>)>,
    /// El color de lo que asoma más allá de la página cuando no se está maquetando a otro tamaño.
    under: [f64; 3],
    /// El tamaño al que se está maquetando, si no es el de la vista (`fix_layout`).
    layout: Cell<Option<[f64; 2]>>,
}

impl WebView {
    /// Crea la vista del panel `pane`, sin poner aún en ninguna ventana. `None` si no se puede
    /// cargar WebKit. `bg`: color de lo que asoma más allá de la página (sRGB).
    pub fn new(pane: usize, bg: [f32; 4]) -> Option<WebView> {
        listen();
        let [r, g, b, _] = bg.map(|v| v as f64);
        let view = ffi::web::View::new([r, g, b], CONSOLE_JS, CONSOLE_HANDLER)?;
        let shared = Rc::new(Shared::new(pane));
        VIEWS.with(|v| v.borrow_mut().insert(view.id(), shared.clone()));
        Some(WebView {
            view,
            shared,
            frame: Cell::new([0.0; 4]),
            shown: Cell::new(false),
            parked: Cell::new(false),
            driven: Cell::new(None),
            alpha: Cell::new(1.0),
            holes: RefCell::new(([0.0; 4], Vec::new())),
            under: [r, g, b],
            layout: Cell::new(None),
        })
    }

    /// Mientras su panel cambia de tamaño: que maquete ya al tamaño final `size` (puntos) con la
    /// vista todavía en el mayor de los dos, y lo que sobra, del color de la página. Así WebKit
    /// tiene la página nueva lista mientras se mueve, sin recortar a destiempo la vieja ni saltar
    /// al acabar. `None`: al tamaño de la vista. false si no se puede (sin el color de la página
    /// o sin esa API en esta versión de WebKit).
    pub fn fix_layout(&self, size: Option<[f64; 2]>) -> bool {
        if self.layout.get() == size {
            return true;
        }
        // Sin color (una imagen o un degradado), lo que sobra no se puede pintar igual: WebKit
        // repite el fondo a partir del ancho maquetado y se ve la costura.
        let color = self.page_color();
        if size.is_some() && color.is_none() {
            return false;
        }
        if !self.view.set_layout_size(size) {
            return false;
        }
        let under = match (size, color) {
            (Some(_), Some([r, g, b, _])) => [r, g, b].map(f64::from),
            _ => self.under,
        };
        self.view.set_under_page(under);
        self.layout.set(size);
        true
    }

    /// Si esta versión de WebKit deja maquetar a otro tamaño que el de la vista (`fix_layout`).
    pub fn can_fix_layout(&self) -> bool {
        self.view.can_fix_layout()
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
        self.parked.set(false);
    }

    /// La quita de la ventana (otra pestaña, plegada, algo encima…); si tenía el foco, se lo da a
    /// midterm. Se quita en vez de esconderla (`setHidden`): escondida dentro de la vista de
    /// winit, WebKit no vuelve a pintar al enseñarla (se queda gris). Fuera de la ventana, la
    /// página deja de pintar y de animarse, como una pestaña de fondo de Safari.
    pub fn hide(&self) {
        if !self.shown.get() && !self.parked.get() {
            return;
        }
        self.unfocus();
        self.shown.set(false);
        self.parked.set(false);
        self.view.remove();
    }

    pub fn shown(&self) -> bool {
        self.shown.get()
    }

    /// Sin verse, pero pintando: dentro de `host` (para WebKit, en la ventana y visible) y fuera de
    /// su borde derecho, donde no se ve ni recibe el ratón. Para cuando un agente la usa
    /// (`drive`) y su panel no se ve: fuera de la ventana, WebKit no pinta, frena los
    /// temporizadores y `requestAnimationFrame`, y para los vídeos. Conserva su tamaño (el de la
    /// ventana si nunca se ha puesto).
    pub fn park(&self, host: &NSView) {
        if self.shown.get() {
            self.unfocus();
        }
        let bounds = host.bounds();
        let [_, _, w, h] = self.frame.get();
        let (w, h) = if w >= 1.0 && h >= 1.0 { (w, h) } else { (bounds.size.width, bounds.size.height) };
        let frame = [bounds.size.width + PARK_GAP, 0.0, w, h];
        if self.frame.get() != frame {
            self.frame.set(frame);
            self.view.set_frame(frame);
        }
        if !self.view.is_in(host) {
            self.view.add_to(host);
        }
        self.shown.set(false);
        self.parked.set(true);
    }

    /// Aparcada en una ventana en pantalla (`park`).
    pub fn parked(&self) -> bool {
        self.parked.get() && self.view.in_visible_window()
    }

    /// Un agente la usa hasta `until`: WebKit la trata como visible aunque la ventana esté tapada
    /// (pinta, anima, reproduce y saca capturas). Sin verse, hay que aparcarla (`park`).
    pub fn drive(&self, until: Instant) {
        if self.driven.get().is_none() {
            self.view.set_occlusion_detection(false);
        }
        self.driven.set(Some(until));
    }

    /// Hasta cuándo la usa un agente (`drive`).
    pub fn driven(&self) -> Option<Instant> {
        self.driven.get()
    }

    /// Deja de usarla el agente: vuelve a pararse cuando no se ve y, si estaba aparcada, se quita.
    pub fn release(&self) {
        if self.driven.take().is_some() {
            self.view.set_occlusion_detection(true);
        }
        if self.parked.get() {
            self.hide();
        }
    }

    /// WebKit puede pintarla ahora: se ve o está aparcada, en una ventana en pantalla (no
    /// minimizada ni con la app oculta).
    pub fn drawable(&self) -> bool {
        (self.shown.get() || self.parked.get()) && self.view.in_visible_window()
    }

    /// Su opacidad (0 a 1): se funde al cambiar de espacio.
    pub fn set_alpha(&self, alpha: f32) {
        if (self.alpha.get() - alpha).abs() > 1e-3 {
            self.alpha.set(alpha);
            self.view.set_alpha(alpha as f64);
        }
    }

    /// Lo que va encima de ella pintado por midterm (paneles flotantes, el PiP…): cajas en puntos
    /// de la ventana, con el radio de sus esquinas. Ahí no se ve la página ni recibe el ratón
    /// (las vistas de AppKit van siempre encima de lo que pinta Metal). Tras `place`.
    pub fn set_holes(&self, holes: &[Hole]) {
        let frame = self.frame.get();
        let [fx, fy, fw, fh] = frame;
        let hits = |&&([x, y, w, h], _): &&Hole| x < fx + fw && x + w > fx && y < fy + fh && y + h > fy;
        let holes: Vec<Hole> = holes.iter().filter(hits).copied().collect();
        let mut last = self.holes.borrow_mut();
        // Sin huecos, el sitio no importa (no hay máscara que mover).
        if last.1 == holes && (holes.is_empty() || last.0 == frame) {
            return;
        }
        self.view.set_holes(&holes);
        *last = (frame, holes);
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

    /// Carga una página propia (`html`) con el origen de `base`.
    pub fn load_html(&self, html: &str, base: &str) {
        self.shared.error.borrow_mut().take();
        self.view.load_html(html, base);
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

    /// El color de fondo de la página (opaco), si se sabe y ya se ha pintado: con él se rellena
    /// lo que la página no cubre mientras su panel cambia de tamaño.
    pub fn page_color(&self) -> Option<[f32; 4]> {
        self.view.painted().then(|| self.shared.bg.get()).flatten()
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
            c.iter().cloned().collect()
        }
    }

    /// Los mensajes de consola guardados, sin copiarlos.
    pub fn console_lines(&self) -> Ref<'_, VecDeque<ConsoleLine>> {
        self.shared.console.borrow()
    }

    /// Las peticiones acabadas guardadas (con las marcas de página), sin copiarlas.
    pub fn network_lines(&self) -> Ref<'_, VecDeque<NetLine>> {
        self.shared.network.borrow()
    }

    /// Cuántas peticiones siguen en curso.
    pub fn inflight(&self) -> usize {
        self.shared.inflight.borrow().len()
    }

    /// Marca para `console_since`: cuántos mensajes se han apuntado hasta ahora.
    pub fn console_mark(&self) -> u64 {
        self.shared.logged.get()
    }

    /// Los mensajes de consola llegados después de `mark` (los que sigan guardados).
    pub fn console_since(&self, mark: u64) -> Vec<ConsoleLine> {
        since(&self.shared.console.borrow(), self.shared.logged.get(), mark)
    }

    /// Las peticiones acabadas (con las marcas de página nueva), de la más vieja a la más nueva,
    /// y las que siguen en curso; `clear` vacía las acabadas.
    pub fn network(&self, clear: bool) -> (Vec<NetLine>, Vec<NetPending>) {
        let mut n = self.shared.network.borrow_mut();
        let done = if clear { n.drain(..).collect() } else { n.iter().cloned().collect() };
        (done, self.shared.inflight.borrow().values().cloned().collect())
    }

    /// Marca para `network_since`.
    pub fn network_mark(&self) -> u64 {
        self.shared.requests.get()
    }

    /// Las peticiones acabadas después de `mark` (las que sigan guardadas).
    pub fn network_since(&self, mark: u64) -> Vec<NetLine> {
        since(&self.shared.network.borrow(), self.shared.requests.get(), mark)
    }

    /// La primera referencia `@eN` libre del navegador (ver `app/mcppage.js`), para leerla y
    /// subirla desde la respuesta de un esquema.
    pub fn refs(&self) -> Rc<Cell<u64>> {
        self.shared.refs.clone()
    }

    /// Captura lo que se ve de la página, en PNG con un píxel por píxel CSS. `done` se llama una
    /// vez, en el hilo principal.
    pub fn snapshot(&self, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        self.view.snapshot(done);
    }

    /// Como `snapshot`, de la parte `rect` (píxeles CSS de la vista, desde arriba a la izquierda) y
    /// a `scale` de su tamaño.
    pub fn snapshot_area(&self, rect: Option<[f64; 4]>, scale: f64, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        // La vista va en puntos: un píxel CSS son `zoom` puntos.
        let z = self.zoom().max(0.01);
        self.view.snapshot_area(rect.map(|r| r.map(|v| v * z)), scale, done);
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
        self.view.set_occlusion_detection(false);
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
    fn page_colors_from_computed_styles() {
        assert_eq!(css_rgb("rgb(255, 0, 51)"), Some([1.0, 0.0, 0.2, 1.0]));
        assert_eq!(css_rgb("rgba(0, 0, 0, 1)"), Some([0.0, 0.0, 0.0, 1.0]));
        // Transparente o a medias: no tapa lo de debajo, no sirve de relleno.
        assert_eq!(css_rgb("rgba(0, 0, 0, 0)"), None);
        assert_eq!(css_rgb("rgba(10, 10, 10, 0.5)"), None);
        assert_eq!(css_rgb(""), None);
        assert_eq!(css_rgb("color(display-p3 1 0 0)"), None);
    }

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
        // ⌃⇥ cambia de pestaña y ⌥⇥ de ventana; el resto sin ⌘ es de la página.
        assert!(k(CTRL, VK_TAB, "\t") && k(CTRL | SHIFT, VK_TAB, "\t"));
        assert!(k(ALT, VK_TAB, "\t") && k(ALT | SHIFT, VK_TAB, "\t"));
        assert!(!k(0, VK_TAB, "\t") && !k(CTRL, 0, "a") && !k(0, 17, "t"));
    }

    #[test]
    fn network_messages_and_page_marks() {
        let s = Shared::new(1);
        s.net(r#"{"ev":"start","id":1,"k":"fetch","m":"GET","u":"http://x/api/a"}"#);
        s.net(r#"{"ev":"start","id":2,"k":"xhr","m":"POST","u":"http://x/api/b"}"#);
        assert_eq!(s.inflight.borrow().len(), 2);
        s.net(r#"{"ev":"end","id":1,"k":"fetch","m":"GET","u":"http://x/api/a","s":200,"ms":12,"e":""}"#);
        // Sin datos en el final (no debería pasar), se toman del principio.
        s.net(r#"{"ev":"end","id":2,"s":500,"ms":30}"#);
        s.net("no es JSON");
        let n = s.network.borrow();
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].status, n[0].ms, n[0].failed()), (200, 12, false));
        assert_eq!((n[1].method.as_str(), n[1].url.as_str(), n[1].failed()), ("POST", "http://x/api/b", true));
        drop(n);
        assert!(s.inflight.borrow().is_empty());

        // Al cambiar de página, lo que seguía en curso queda como sin acabar.
        s.net(r#"{"ev":"start","id":3,"k":"fetch","m":"GET","u":"http://x/slow"}"#);
        s.net_page("http://x/next");
        let n = s.network.borrow();
        assert_eq!(n.len(), 4);
        assert!(n[2].failed() && n[2].error.contains("unfinished"));
        assert!(n[3].page() && !n[3].failed() && n[3].url == "http://x/next");
        assert_eq!(s.requests.get(), 4);
    }

    #[test]
    fn since_takes_what_came_after_the_mark() {
        let q: VecDeque<u32> = [5, 6, 7].into_iter().collect();
        // Apuntados 7 en total (los 4 primeros ya no están): desde la marca 5, los 2 últimos.
        assert_eq!(since(&q, 7, 5), vec![6, 7]);
        assert_eq!(since(&q, 7, 7), Vec::<u32>::new());
        // Más nuevos de los que quedan (se vació la lista): todos los que hay.
        assert_eq!(since(&q, 10, 0), vec![5, 6, 7]);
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
