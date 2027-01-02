//! macOS: a `WKWebView` as a subview of the window, layered over what midterm draws. The view,
//! its subclass (for shortcuts), and its delegate live in `ffi::web`; here we track per-view
//! state (error, console) and which keybindings belong to midterm.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_app_kit::NSView;
use serde::Deserialize;

use crate::i18n::{t, S};

use super::{ConsoleLine, Event, Hole, NetLine, NetPending, PickPayload};

/// Integrated browser is available.
pub const AVAILABLE: bool = true;

/// Where pages are hosted: the window's winit view.
pub type Host = Retained<NSView>;

/// The window's winit view where pages are hosted.
pub fn host_view(window: &winit::window::Window) -> Option<Host> {
    ffi::appkit::view(window)
}

// Suppresses App Nap while held: a page driven by an agent keeps running at full speed even when
// midterm is behind another app.
pub use ffi::appkit::Awake;

/// `NSURLErrorCancelled` (superseded by another navigation) and `WebKitErrorFrameLoadInterrupted`
/// (the response was a download): not errors worth displaying.
const IGNORED_ERRORS: [isize; 2] = [-999, 102];

/// Listener receiving view notifications (see `set_notify`).
type Notify = Rc<dyn Fn(usize, Event)>;

struct Shared {
    pane: usize,
    /// Last load error, cleared when a new load starts.
    error: RefCell<Option<String>>,
    /// A `Changed` event is already in flight and has not been acknowledged by the App yet.
    pending: Cell<bool>,
    /// Recent page console output (see `CONSOLE_JS`).
    console: RefCell<VecDeque<ConsoleLine>>,
    /// Total console messages recorded since this view was created.
    logged: Cell<u64>,
    /// Recent page requests and navigation markers (see `CONSOLE_JS`).
    network: RefCell<VecDeque<NetLine>>,
    /// Requests still awaiting a response, keyed by their page-side sequence ID.
    inflight: RefCell<BTreeMap<u64, NetPending>>,
    /// Total `network` entries recorded since this view was created.
    requests: Cell<u64>,
    /// Next unused `@eN` reference for the next snapshot (see `app/mcppage.js`): monotonically
    /// increasing across navigations so stale refs never point to a different element.
    refs: Rc<Cell<u64>>,
    /// Page background color, if known (see `BG_LEVEL`).
    bg: Cell<Option<[f32; 4]>>,
    /// Random per-activation token for the visual picker (only valid in `defaultClientWorld`).
    pick_token: RefCell<Option<String>>,
    /// Timestamps of recent popup requests (`may_open`).
    opened: RefCell<VecDeque<Instant>>,
}

/// Payload sent by `CONSOLE_JS` for each request, on `start` and `end`.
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

/// Console messages retained per page.
const CONSOLE_MAX: usize = 500;
/// Completed requests retained (and max concurrent in-flight requests tracked).
const NET_MAX: usize = 300;
/// Level under which `CONSOLE_JS` sends network events.
const NET_LEVEL: &str = "__midterm_net";
/// Level under which `CONSOLE_JS` sends the page background color (see `page_color`).
const BG_LEVEL: &str = "__midterm_bg";
/// Maximum accepted message size from the page (bytes): generous for `CONSOLE_JS` output.
const MESSAGE_MAX: usize = 32 * 1024;
/// Message handler name written to by `CONSOLE_JS`.
const CONSOLE_HANDLER: &str = "midtermConsole";

/// Injected at the start of every document: forwards page console logs, uncaught errors,
/// unhandled promise rejections, and failed resource loads to midterm, and replaces WebKit's `[?]`
/// broken-image icon with a subtle placeholder.
/// The MCP helper is transmitted once per document and initialized lazily on use. Each wait poll
/// only sends the call, even across dozens of retries.
const CONSOLE_JS: &str = concat!(
    r#"(() => {
  let page;
  Object.defineProperty(window, '__midtermPage', { get: () => page ??= Object.freeze("#,
    include_str!("../app/mcppage.js"),
    r#") });
})();
(() => {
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
        try { h.postMessage(JSON.stringify([level, Array.from(args, fmt).join(' ').slice(0, 4000).toWellFormed()])); } catch {}
      };
      for (const level of ['log', 'info', 'warn', 'error', 'debug']) {
        const orig = console[level];
        console[level] = function (...args) { send(level, args); return orig.apply(this, args); };
      }
      addEventListener('error', (e) => {
        const t = e.target;
        if (t && t !== window && (t.src || t.href)) send('error', ['Failed to load', t.src || t.href]);
        // No file or detail: cross-origin script or code run by midterm (`eval`).
        else if (!(e.message === 'Script error.' && !e.filename)) send('error', [e.error || `${e.message} (${e.filename}:${e.lineno})`]);
      }, true);
      addEventListener('unhandledrejection', (e) => send('error', ['Unhandled promise rejection:', e.reason]));
    }
  }
  // Page background color (`WebView::page_color`), on load and whenever it changes: `html`'s or,
  // if unset, `body`'s; empty if it is an image or gradient, or if unset and the system canvas
  // may be dark.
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
  // Page requests (`fetch` and `XMLHttpRequest`): forwarded to midterm (`browser_network`) and
  // tracked in `__midtermNet` while in flight (`browser_wait` with `network_idle`).
  if (!window.__midtermNet) {
    const N = { inflight: 0, last: performance.now(), active: new Map(), id: 0 };
    Object.defineProperty(window, '__midtermNet', { value: N });
    const post = (o) => { if (h) try { h.postMessage(JSON.stringify(['__midterm_net', JSON.stringify(o)])); } catch {} };
    // Truncated up front: a multi-MB `data:` URL `fetch` must not cross into midterm (or go
    // through `new URL`).
    const cut = (s, n) => (s.length > n ? s.slice(0, n) + '…' : s).toWellFormed();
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
        const previous = req.get(this);
        const next = { m: 'GET', u: '' };
        try { next.m = String(m || 'GET').toUpperCase(); next.u = abs(u); } catch {}
        req.set(this, next);
        let result;
        try { result = open.apply(this, arguments); } catch (e) {
          if (previous) req.set(this, previous);
          else req.delete(this);
          throw e;
        }
        // open() can supersede a request without firing abort or loadend.
        if (previous?.finish) previous.finish(0, 'aborted');
        return result;
      };
      X.send = function () {
        const r = req.get(this) || { m: 'GET', u: '' };
        if (r.finish) return send.apply(this, arguments);
        const id = begin('xhr', r.m, r.u);
        const listeners = new AbortController();
        const options = { signal: listeners.signal, capture: true };
        const finish = (status, error) => {
          if (r.finish !== finish) return;
          delete r.finish;
          listeners.abort();
          end(id, status, error);
        };
        r.finish = finish;
        // The page may reuse the XHR object inside onload, before the previous loadend fires.
        this.addEventListener('load', () => finish(this.status, ''), options);
        this.addEventListener('error', () => finish(0, 'network error'), options);
        this.addEventListener('abort', () => finish(0, 'aborted'), options);
        this.addEventListener('timeout', () => finish(0, 'timeout'), options);
        this.addEventListener('loadend', () => { if (this.readyState === 4) finish(this.status, ''); }, options);
        try { return send.apply(this, arguments); } catch (x) { finish(0, why(x)); throw x; }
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
})();"#
);

thread_local! {
    /// Live views, keyed by `ffi::web::View::id`.
    static VIEWS: RefCell<HashMap<usize, Rc<Shared>>> = RefCell::new(HashMap::new());
    static NOTIFY: RefCell<Option<Notify>> = const { RefCell::new(None) };
    static READY: Cell<bool> = const { Cell::new(false) };
}

/// Registers the callback for view events (`pane` is the view's pane ID). Invoked on the main
/// thread while AppKit is dispatching an event: it must only enqueue.
pub fn set_notify(f: impl Fn(usize, Event) + 'static) {
    NOTIFY.with(|n| *n.borrow_mut() = Some(Rc::new(f)));
}

/// Hooks into `ffi::web` when the first view is created.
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
                // The new page has started arriving: record a marker in the console to separate
                // entries per load.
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
        E::Crashed => {
            if let Some(s) = s {
                *s.error.borrow_mut() = Some(t(S::WebCrashed).into());
            }
            send(id, Event::Changed);
        },
        E::Popup(url) => {
            let asked = !url.is_empty() && url != "about:blank";
            if asked && s.is_some_and(|s| may_open(&mut s.opened.borrow_mut(), Instant::now())) {
                send(id, Event::Popup(url));
            }
        },
        // Visual picker message from `WKContentWorld.defaultClientWorld`, authenticated with the
        // current activation's random token (inaccessible to page scripts).
        E::Picker(body) => {
            if body.len() > MESSAGE_MAX {
                return;
            }
            if let Ok((level, token, text)) = serde_json::from_str::<(String, String, String)>(&body) {
                let valid =
                    s.as_ref().and_then(|s| s.pick_token.borrow_mut().take()).is_some_and(|expected| expected == token);
                if !valid {
                    return;
                }
                if level == "__midterm_pick" {
                    if let Ok(payload) = serde_json::from_str::<PickPayload>(&text) {
                        send(id, Event::Picked(payload));
                    }
                } else if level == "__midterm_pick_cancel" {
                    send(id, Event::PickCancelled);
                }
            }
        },
        // A message from `CONSOLE_JS`: `[level, text]` as JSON.
        E::Console(body) => {
            // `CONSOLE_JS` already truncates its output (4000 chars, 2000-char URLs), but a page
            // can post to the handler directly: without this cap, hundreds of multi-MB messages
            // would accumulate in `console` and `network`.
            if body.len() > MESSAGE_MAX {
                return;
            }
            if let Ok((level, text)) = serde_json::from_str::<(String, String)>(&body) {
                if level == "__midterm_pick" || level == "__midterm_pick_cancel" {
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

/// Minimum gap between popup windows requested by a page, and max count within `OPEN_SPAN`.
const OPEN_GAP: Duration = Duration::from_millis(500);
const OPEN_SPAN: Duration = Duration::from_secs(10);
const OPEN_MAX: usize = 6;

/// Whether the page may open another window right now. WebKit only forwards popups triggered by a
/// user gesture, but a single gesture stays valid for several seconds and can request many, and
/// external URLs open in the user's browser.
fn may_open(opened: &mut VecDeque<Instant>, now: Instant) -> bool {
    while opened.front().is_some_and(|t| now.saturating_duration_since(*t) >= OPEN_SPAN) {
        opened.pop_front();
    }
    if opened.len() >= OPEN_MAX || opened.back().is_some_and(|t| now.saturating_duration_since(*t) < OPEN_GAP) {
        return false;
    }
    opened.push_back(now);
    true
}

/// `rgb(r, g, b)` (or opaque `rgba`), as returned by `getComputedStyle`, normalized to 0..=1.
fn css_rgb(s: &str) -> Option<[f32; 4]> {
    let inner = s.trim().strip_prefix("rgba(").or_else(|| s.trim().strip_prefix("rgb("))?.strip_suffix(')')?;
    let v: Vec<f32> =
        inner.split([',', ' ', '/']).filter(|p| !p.is_empty()).map(|p| p.parse().ok()).collect::<Option<_>>()?;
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

// ───────────────────────── Keys ─────────────────────────

// ───────────────────────── MidtermWebView ─────────────────────────

#[cfg(test)]
const SHIFT: usize = 1 << 17;
const CTRL: usize = 1 << 18;
const ALT: usize = 1 << 19;
const CMD: usize = 1 << 20;
/// Virtual key codes (`kVK_…`): ⇥, ⌫, ⌦, and arrow keys.
const VK_TAB: u16 = 48;
const VK_DELETE: u16 = 51;
const VK_FORWARD_DELETE: u16 = 117;

/// Whether a key event belongs to midterm even when the page has focus: everything with ⌘ except
/// text editing (⌘C, ⌘V, ⌘X, ⌘A, ⌘Z, ⇧⌘Z, and ⌘ with arrows, ⌫, or ⌦), plus ⌃⇥ to switch tabs.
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
            pick_token: RefCell::new(None),
            opened: RefCell::new(VecDeque::new()),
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

    /// A network event from `CONSOLE_JS` (JSON-encoded `NetMsg`).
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

    /// Another page started loading: any still-pending requests will never complete.
    fn net_page(&self, url: &str) {
        let left = std::mem::take(&mut *self.inflight.borrow_mut());
        for p in left.into_values() {
            let ms = p.since.elapsed().as_millis() as u64;
            let error = "unfinished: the page changed".to_string();
            self.push_net(NetLine {
                at: Instant::now(),
                kind: p.kind,
                method: p.method,
                url: p.url,
                status: 0,
                ms,
                error,
            });
        }
        let at = Instant::now();
        let mark = NetLine {
            at,
            kind: "page".into(),
            method: String::new(),
            url: url.into(),
            status: 0,
            ms: 0,
            error: String::new(),
        };
        self.push_net(mark);
    }
}

/// Distance beyond the right edge of the window where a parked page is placed (`WebView::park`),
/// in points.
const PARK_GAP: f64 = 64.0;

/// A browser view: the WebKit view and its tracked state. Removed from the window on drop.
pub struct WebView {
    view: ffi::web::View,
    shared: Rc<Shared>,
    /// Last assigned frame (in points, top-down y) and whether it is visible.
    frame: Cell<[f64; 4]>,
    shown: Cell<bool>,
    /// Parked: attached to the window but positioned outside its right edge (`park`).
    parked: Cell<bool>,
    /// Deadline until which an agent is driving this view (`drive`).
    driven: Cell<Option<Instant>>,
    /// Opacity (`set_alpha`).
    alpha: Cell<f32>,
    /// Last cutout regions (`set_holes`) and the frame they were computed for.
    holes: RefCell<([f64; 4], Vec<Hole>)>,
    /// Under-page background color shown outside the page when not laying out at a fixed size.
    under: [f64; 3],
    /// Fixed layout size when different from the view frame (`fix_layout`).
    layout: Cell<Option<[f64; 2]>>,
}

impl WebView {
    /// Creates the view for `pane`, not yet attached to any window. Returns `None` if WebKit
    /// cannot be loaded. `bg`: under-page color shown outside the page (sRGB). `isolated`: see
    /// `ffi::web::View::new`.
    pub fn new(pane: usize, bg: [f32; 4], isolated: bool) -> Option<WebView> {
        listen();
        let [r, g, b, _] = bg.map(|v| v as f64);
        let view = ffi::web::View::new([r, g, b], CONSOLE_JS, CONSOLE_HANDLER, isolated)?;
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

    /// While its pane is resizing: lay out at the target `size` (points) while keeping the view at
    /// the larger of the two sizes, filling any excess with the page background color. That way
    /// WebKit has the new layout ready during the animation without prematurely clipping the old
    /// one or snapping at the end. `None`: track the view size. Returns `false` if unsupported
    /// (unknown page color or missing API in this WebKit version).
    pub fn fix_layout(&self, size: Option<[f64; 2]>) -> bool {
        if self.layout.get() == size {
            return true;
        }
        // Without a solid color (image or gradient), excess area cannot be matched cleanly: WebKit
        // repeats the background beyond the layout width and shows a seam.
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

    /// Whether this WebKit version supports laying out at a fixed size (`fix_layout`).
    pub fn can_fix_layout(&self) -> bool {
        self.view.can_fix_layout()
    }

    /// Places the view in the window's `host` view (winit's view) at `frame` (points, top-left
    /// origin: winit's view is flipped).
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

    /// Removes the view from the window (another tab, collapsed, occluded…). If it had focus,
    /// hands focus back to midterm. Removed rather than hidden (`setHidden`): hidden inside
    /// winit's view, WebKit fails to repaint when unhidden (stays gray). Detached from the window,
    /// the page stops painting and animating, like a background tab in Safari.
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

    /// Off-screen but still painting: attached to `host` (so WebKit treats it as visible in a
    /// window) and placed past its right edge where it cannot be seen or clicked. Used when an
    /// agent drives the page (`drive`) while its pane is hidden: detached from the window, WebKit
    /// stops painting, throttles timers and `requestAnimationFrame`, and pauses videos. Keeps its
    /// size (or the window size if never placed). Never holds keyboard focus.
    pub fn park(&self, host: &NSView) {
        self.unfocus();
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

    /// Parked in an on-screen window (`park`).
    pub fn parked(&self) -> bool {
        self.parked.get() && self.view.in_visible_window()
    }

    /// Driven by an agent until `until`: WebKit treats it as visible even if the window is
    /// occluded (paints, animates, plays media, and takes snapshots). Must be parked (`park`) if
    /// hidden.
    pub fn drive(&self, until: Instant) {
        if self.driven.get().is_none() {
            self.view.set_occlusion_detection(false);
        }
        self.driven.set(Some(until));
    }

    /// Until when an agent is driving this view (`drive`).
    pub fn driven(&self) -> Option<Instant> {
        self.driven.get()
    }

    /// Stops agent-driven mode: resumes throttling when hidden and detaches if parked.
    pub fn release(&self) {
        if self.driven.take().is_some() {
            self.view.set_occlusion_detection(true);
        }
        if self.parked.get() {
            self.hide();
        }
    }

    /// Whether WebKit can paint this view right now: shown or parked in an on-screen window (not
    /// minimized and app not hidden).
    pub fn drawable(&self) -> bool {
        (self.shown.get() || self.parked.get()) && self.view.in_visible_window()
    }

    /// Opacity (0 to 1): fades during workspace transitions.
    pub fn set_alpha(&self, alpha: f32) {
        if (self.alpha.get() - alpha).abs() > 1e-3 {
            self.alpha.set(alpha);
            self.view.set_alpha(alpha as f64);
        }
    }

    /// Regions drawn by midterm on top of the page (floating panels, PiP…): boxes in window points
    /// with corner radii. The page is masked out and ignores mouse events there (AppKit views
    /// always sit above Metal rendering). Call after `place`.
    pub fn set_holes(&self, holes: &[Hole]) {
        let frame = self.frame.get();
        let [fx, fy, fw, fh] = frame;
        let hits = |&&([x, y, w, h], _): &&Hole| x < fx + fw && x + w > fx && y < fy + fh && y + h > fy;
        let holes: Vec<Hole> = holes.iter().filter(hits).copied().collect();
        let mut last = self.holes.borrow_mut();
        // With no holes, the frame position does not matter (no mask to move).
        if last.1 == holes && (holes.is_empty() || last.0 == frame) {
            return;
        }
        self.view.set_holes(&holes);
        *last = (frame, holes);
    }

    /// Whether the view is attached to `host` (the winit window view).
    pub fn in_host(&self, host: &NSView) -> bool {
        self.view.is_in(host)
    }

    pub fn focused(&self) -> bool {
        self.view.focused()
    }

    /// Gives the view keyboard focus (if visible).
    pub fn focus(&self) {
        if self.shown.get() && !self.focused() {
            self.view.focus();
        }
    }

    /// If focused, returns keyboard focus to winit's view.
    pub fn unfocus(&self) {
        if self.focused() {
            self.view.focus_host();
        }
    }

    pub fn load(&self, url: &str) {
        self.shared.error.borrow_mut().take();
        self.view.load(url);
    }

    /// Loads custom HTML (`html`) with the origin of `base`.
    pub fn load_html(&self, html: &str, base: &str) {
        self.shared.error.borrow_mut().take();
        self.view.load_html(html, base);
    }

    /// Reloads. If no page is loaded yet (initial load failed), retries `url`.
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

    /// Load progress from 0 to 1.
    pub fn progress(&self) -> f64 {
        self.view.progress()
    }

    pub fn can_back(&self) -> bool {
        self.view.can_back()
    }

    pub fn can_forward(&self) -> bool {
        self.view.can_forward()
    }

    /// Opaque page background color, if known and already painted: used to fill uncovered areas
    /// while the pane resizes.
    pub fn page_color(&self) -> Option<[f32; 4]> {
        self.view.painted().then(|| self.shared.bg.get()).flatten()
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.borrow().clone()
    }

    /// The App has handled the last `Changed` event: future changes will notify again.
    pub fn ack(&self) {
        self.shared.pending.set(false);
    }

    /// Page zoom factor (1 = 100%).
    pub fn zoom(&self) -> f64 {
        self.view.zoom()
    }

    pub fn set_zoom(&self, z: f64) {
        self.view.set_zoom(z);
    }

    /// Opens the Web Inspector (Safari's) alongside the page. Returns `false` if this WebKit
    /// version does not allow it.
    pub fn inspect(&self) -> bool {
        self.view.inspect()
    }
}

/// Agent APIs (see `crate::mcp`).
impl WebView {
    pub fn clear_console(&self) {
        self.shared.console.borrow_mut().clear();
    }

    /// Retained console messages, without copying.
    pub fn console_lines(&self) -> Ref<'_, VecDeque<ConsoleLine>> {
        self.shared.console.borrow()
    }

    /// Retained completed requests (including page markers), without copying.
    pub fn network_lines(&self) -> Ref<'_, VecDeque<NetLine>> {
        self.shared.network.borrow()
    }

    /// Number of requests currently in flight.
    pub fn inflight(&self) -> usize {
        self.shared.inflight.borrow().len()
    }

    /// Total console messages recorded so far, even if the log was cleared.
    pub fn console_mark(&self) -> u64 {
        self.shared.logged.get()
    }

    pub fn clear_network(&self) {
        self.shared.network.borrow_mut().clear();
    }

    /// Requests currently in flight. The report shows at most the first 20.
    pub fn network_pending(&self) -> Ref<'_, BTreeMap<u64, NetPending>> {
        self.shared.inflight.borrow()
    }

    /// Total requests and page markers recorded so far.
    pub fn network_mark(&self) -> u64 {
        self.shared.requests.get()
    }

    /// Next unused `@eN` reference for this browser (see `app/mcppage.js`), to read and advance
    /// from snapshot results.
    pub fn refs(&self) -> Rc<Cell<u64>> {
        self.shared.refs.clone()
    }

    /// Captures the visible page as PNG at 1 pixel per CSS pixel. `done` is called once on the
    /// main thread.
    pub fn snapshot(&self, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        self.view.snapshot(done);
    }

    /// Like `snapshot`, for region `rect` (CSS pixels in the view, top-left origin) at `scale`.
    pub fn snapshot_area(
        &self,
        rect: Option<[f64; 4]>,
        scale: f64,
        done: impl FnOnce(Result<Vec<u8>, String>) + 'static,
    ) {
        // The view uses points: one CSS pixel equals `zoom` points.
        let z = self.zoom().max(0.01);
        self.view.snapshot_area(rect.map(|r| r.map(|v| v * z)), scale, done);
    }

    /// Runs the body of an async function (`return`, `await`) in the page and returns its result
    /// as text. If a body is invalid JavaScript (`SyntaxError`, raised before execution), tries
    /// the next one. `done` is called once on the main thread. Counts as a user gesture for the
    /// page: only use for acting on it (see `look`).
    pub fn eval(&self, bodies: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
        self.view.eval(bodies, true, done);
    }

    /// Like `eval`, for inspecting the page: nothing it triggers counts as a user gesture. The body
    /// cannot `await`.
    pub fn look(&self, bodies: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
        self.view.eval(bodies, false, done);
    }

    /// Activates the Click-to-Prompt visual picker on the page in an isolated `WKContentWorld`.
    pub fn start_picker(&self) {
        let mut raw = [0u8; 16];
        if getrandom::fill(&mut raw).is_err() {
            return;
        }
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        *self.shared.pick_token.borrow_mut() = Some(token.clone());
        let note = serde_json::Value::from(crate::i18n::t(crate::i18n::S::WebPickNote));
        let script =
            format!("const __MIDTERM_PICK_TOKEN = {token:?};\nconst __MIDTERM_PICK_NOTE = {note};\n{PICKER_START_JS}");
        self.view.eval_isolated(vec![script], |_| {});
    }

    /// Deactivates the visual picker if it was open.
    pub fn stop_picker(&self) {
        self.shared.pick_token.borrow_mut().take();
        self.view.eval_isolated(vec![PICKER_STOP_JS.to_owned()], |_| {});
    }
}

const PICKER_STOP_JS: &str = r#"if (window.__midtermPickerCleanup) { window.__midtermPickerCleanup(); } return "ok";"#;

const PICKER_START_JS: &str = include_str!("picker.js");

#[cfg(feature = "bench")]
impl WebView {
    /// Bench: keep WebKit painting even when the window is occluded (bench windows usually are).
    pub fn ignore_occlusion(&self) {
        self.view.set_occlusion_detection(false);
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        self.unfocus();
        // Dropping `view` stops observation and removes it from the window.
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
        // Transparent or semi-transparent: does not cover what is underneath, unusable as fill.
        assert_eq!(css_rgb("rgba(0, 0, 0, 0)"), None);
        assert_eq!(css_rgb("rgba(10, 10, 10, 0.5)"), None);
        assert_eq!(css_rgb(""), None);
        assert_eq!(css_rgb("color(display-p3 1 0 0)"), None);
    }

    #[test]
    fn a_page_cannot_flood_the_browser_with_windows() {
        let (mut opened, start) = (VecDeque::new(), Instant::now());
        let at = |ms: u64| start + Duration::from_millis(ms);
        // One gesture requests a hundred in a row: only the first succeeds.
        let burst = (0..100).filter(|i| may_open(&mut opened, at(*i))).count();
        assert_eq!(burst, 1);
        // Continuously for a minute: at most `OPEN_MAX` per `OPEN_SPAN`.
        let minute = (1..600).filter(|i| may_open(&mut opened, at(i * 100))).count();
        assert_eq!(minute + burst, OPEN_MAX * 6);
        // Manual link clicks, one every two seconds, are unaffected.
        let mut opened = VecDeque::new();
        assert!((0..50).all(|i| may_open(&mut opened, at(i * 2000))));
    }

    #[test]
    fn keys_for_midterm_and_for_the_page() {
        let k = |flags, code, c| for_midterm(flags, code, c);
        // ⌘T, ⌘W, ⌘R, ⌘L: handled by midterm.
        assert!(k(CMD, 17, "t") && k(CMD, 13, "w") && k(CMD, 15, "r") && k(CMD, 37, "l"));
        // Page editing: copy, paste, cut, select all, undo, redo.
        assert!(!k(CMD, 8, "c") && !k(CMD, 9, "v") && !k(CMD, 7, "x") && !k(CMD, 0, "a"));
        assert!(!k(CMD, 6, "z") && !k(CMD | SHIFT, 6, "Z"));
        // ⌘ with arrows or ⌫ edits text; ⌥⌘ and ⌃⌘ with arrows move and resize panes.
        assert!(!k(CMD, 123, "") && !k(CMD, VK_DELETE, ""));
        assert!(k(CMD | ALT, 123, "") && k(CMD | CTRL, 124, ""));
        // ⌃⇥ switches tabs and ⌥⇥ switches windows; everything else without ⌘ goes to the page.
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
        // Missing metadata on end (should not happen): fall back to start data.
        s.net(r#"{"ev":"end","id":2,"s":500,"ms":30}"#);
        s.net("no es JSON");
        let n = s.network.borrow();
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].status, n[0].ms, n[0].failed()), (200, 12, false));
        assert_eq!((n[1].method.as_str(), n[1].url.as_str(), n[1].failed()), ("POST", "http://x/api/b", true));
        drop(n);
        assert!(s.inflight.borrow().is_empty());

        // On navigation, requests still in flight are recorded as unfinished.
        s.net(r#"{"ev":"start","id":3,"k":"fetch","m":"GET","u":"http://x/slow"}"#);
        s.net_page("http://x/next");
        let n = s.network.borrow();
        assert_eq!(n.len(), 4);
        assert!(n[2].failed() && n[2].error.contains("unfinished"));
        assert!(n[3].page() && !n[3].failed() && n[3].url == "http://x/next");
        assert_eq!(s.requests.get(), 4);
    }
}
