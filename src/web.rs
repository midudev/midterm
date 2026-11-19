//! El navegador de midterm: un `WKWebView` (el motor de Safari, que ya viene con macOS) como
//! subvista de la ventana, encima de lo que pinta midterm.
//!
//! WebKit no se enlaza: se carga con `dlopen` la primera vez que se abre un navegador, así que sin
//! usarlo no cuesta ni memoria ni tiempo de arranque. Las clases que hacen falta se crean en tiempo
//! de ejecución (no hay tipos de WebKit al compilar):
//!
//! - `MidtermWebView`, subclase de `WKWebView` que devuelve a midterm los atajos con ⌘ (salvo los
//!   de edición: copiar, pegar, deshacer…) y le sigue contando los modificadores y el ratón
//!   mientras la página tiene el foco.
//! - `MidtermWebDelegate`, delegado de navegación y de interfaz de todas las vistas, que además
//!   observa (KVO) el título, la dirección y la carga.
//!
//! Lo que pasa en una vista llega a la App como `Event`, por el aviso de `set_notify`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::OnceLock;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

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

/// Propiedades del `WKWebView` que se observan.
const OBSERVED: [&str; 6] = ["title", "URL", "loading", "estimatedProgress", "canGoBack", "canGoForward"];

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
}

thread_local! {
    /// Las vistas vivas, por su dirección: los métodos de las clases de Objective-C solo reciben
    /// el objeto.
    static VIEWS: RefCell<HashMap<usize, Rc<Shared>>> = RefCell::new(HashMap::new());
    static NOTIFY: RefCell<Option<Notify>> = const { RefCell::new(None) };
    /// El delegado, uno para todas las vistas (se crea con la primera).
    static DELEGATE: OnceCell<Option<Retained<AnyObject>>> = const { OnceCell::new() };
}

/// Quién recibe lo que pasa en las vistas (`pane`, el panel de la vista). Se llama en el hilo
/// principal, mientras AppKit reparte un evento: debe limitarse a encolar.
pub fn set_notify(f: impl Fn(usize, Event) + 'static) {
    NOTIFY.with(|n| *n.borrow_mut() = Some(Rc::new(f)));
}

/// Carga WebKit (una vez) y devuelve `WKWebView`.
fn wk() -> Option<&'static AnyClass> {
    static WK: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *WK.get_or_init(|| {
        // SAFETY: cargar un framework del sistema; sus inicializadores son los de cualquier app que
        // lo enlace.
        let h = unsafe {
            libc::dlopen(c"/System/Library/Frameworks/WebKit.framework/WebKit".as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL)
        };
        if h.is_null() {
            return None;
        }
        AnyClass::get(c"WKWebView")
    })
}

fn web_class() -> Option<&'static AnyClass> {
    static CLS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *CLS.get_or_init(|| {
        let sup = wk()?;
        if let Some(c) = AnyClass::get(c"MidtermWebView") {
            return Some(c);
        }
        let mut b = ClassBuilder::new(c"MidtermWebView", sup)?;
        // SAFETY: las firmas son las de NSResponder (`-(BOOL)performKeyEquivalent:(NSEvent *)`…).
        unsafe {
            b.add_method(sel!(performKeyEquivalent:), perform_key_equivalent as extern "C" fn(_, _, _) -> _);
            b.add_method(sel!(keyDown:), key_down as extern "C" fn(_, _, _));
            b.add_method(sel!(flagsChanged:), flags_changed as extern "C" fn(_, _, _));
            b.add_method(sel!(mouseMoved:), mouse_moved as extern "C" fn(_, _, _));
            b.add_method(sel!(becomeFirstResponder), become_first_responder as extern "C" fn(_, _) -> _);
        }
        Some(b.register())
    })
}

fn delegate() -> Option<Retained<AnyObject>> {
    DELEGATE.with(|d| {
        d.get_or_init(|| {
            wk()?;
            let cls = match AnyClass::get(c"MidtermWebDelegate") {
                Some(c) => c,
                None => {
                    let mut b = ClassBuilder::new(c"MidtermWebDelegate", class!(NSObject))?;
                    // SAFETY: las firmas son las de WKNavigationDelegate, WKUIDelegate y
                    // `observeValueForKeyPath:ofObject:change:context:` de NSObject.
                    unsafe {
                        b.add_method(
                            sel!(webView:didStartProvisionalNavigation:),
                            nav_started as extern "C" fn(_, _, _, _),
                        );
                        b.add_method(sel!(webView:didCommitNavigation:), nav_started as extern "C" fn(_, _, _, _));
                        b.add_method(sel!(webView:didFinishNavigation:), nav_finished as extern "C" fn(_, _, _, _));
                        b.add_method(
                            sel!(webView:didFailNavigation:withError:),
                            nav_failed as extern "C" fn(_, _, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:didFailProvisionalNavigation:withError:),
                            nav_failed as extern "C" fn(_, _, _, _, _),
                        );
                        b.add_method(
                            sel!(webViewWebContentProcessDidTerminate:),
                            content_terminated as extern "C" fn(_, _, _),
                        );
                        b.add_method(
                            sel!(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:),
                            create_web_view as extern "C" fn(_, _, _, _, _, _) -> _,
                        );
                        b.add_method(
                            sel!(observeValueForKeyPath:ofObject:change:context:),
                            observe as extern "C" fn(_, _, _, _, _, _),
                        );
                    }
                    b.register()
                },
            };
            // SAFETY: `new` de una subclase de NSObject sin nada que inicializar.
            let obj: Retained<AnyObject> = unsafe { msg_send![cls, new] };
            Some(obj)
        })
        .clone()
    })
}

fn shared(view: *const AnyObject) -> Option<Rc<Shared>> {
    VIEWS.with(|v| v.borrow().get(&(view as usize)).cloned())
}

fn send(view: *const AnyObject, ev: Event) {
    let Some(s) = shared(view) else { return };
    if matches!(ev, Event::Changed) && s.pending.replace(true) {
        return;
    }
    let f = NOTIFY.with(|n| n.borrow().clone());
    if let Some(f) = f {
        f(s.pane, ev);
    }
}

// ───────────────────────── MidtermWebView ─────────────────────────

/// La vista (o algo dentro de ella) tiene el foco del teclado de su ventana.
///
/// # Safety
/// `view` es un NSView vivo y esto corre en el hilo principal.
unsafe fn has_focus(view: &AnyObject) -> bool {
    let window: *mut AnyObject = msg_send![view, window];
    let Some(window) = window.as_ref() else { return false };
    let fr: *mut AnyObject = msg_send![window, firstResponder];
    let Some(fr) = fr.as_ref() else { return false };
    if std::ptr::eq(fr, view) {
        return true;
    }
    let is_view: bool = msg_send![fr, isKindOfClass: class!(NSView)];
    is_view && msg_send![fr, isDescendantOf: view]
}

/// La vista de winit, en la que está la del navegador.
///
/// # Safety
/// Como `has_focus`.
unsafe fn host(view: &AnyObject) -> Option<&AnyObject> {
    let sup: *mut AnyObject = msg_send![view, superview];
    sup.as_ref()
}

/// Modificadores (`NSEventModifierFlags`) y código de tecla de un `NSEvent`.
///
/// # Safety
/// `event` es un NSEvent de teclado.
unsafe fn key_info(event: &AnyObject) -> (usize, u16) {
    let flags: usize = msg_send![event, modifierFlags];
    let code: u16 = msg_send![event, keyCode];
    (flags, code)
}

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

/// # Safety
/// `event` es un NSEvent de teclado.
unsafe fn event_for_midterm(event: &AnyObject) -> bool {
    let (flags, code) = key_info(event);
    let chars: *mut NSString = msg_send![event, charactersIgnoringModifiers];
    let chars = chars.as_ref().map(|s| s.to_string()).unwrap_or_default();
    for_midterm(flags, code, &chars)
}

extern "C" fn perform_key_equivalent(this: &AnyObject, _: Sel, event: *mut AnyObject) -> Bool {
    // SAFETY: AppKit llama en el hilo principal con un NSEvent de teclado; la superclase existe
    // (esta clase solo se crea si se ha cargado WebKit).
    unsafe {
        if let Some(ev) = event.as_ref() {
            if has_focus(this) && event_for_midterm(ev) {
                if let Some(h) = host(this) {
                    let _: () = msg_send![h, keyDown: ev];
                    return Bool::YES;
                }
            }
        }
        let Some(sup) = wk() else { return Bool::NO };
        msg_send![super(this, sup), performKeyEquivalent: event]
    }
}

extern "C" fn key_down(this: &AnyObject, _: Sel, event: *mut AnyObject) {
    // SAFETY: como `perform_key_equivalent`.
    unsafe {
        if let Some(ev) = event.as_ref() {
            if event_for_midterm(ev) {
                if let Some(h) = host(this) {
                    let _: () = msg_send![h, keyDown: ev];
                    return;
                }
            }
        }
        if let Some(sup) = wk() {
            let _: () = msg_send![super(this, sup), keyDown: event];
        }
    }
}

/// Los modificadores también para midterm: si no, creería que ⌘ sigue pulsada tras soltarla con
/// la página enfocada (y un clic en el terminal abriría enlaces).
extern "C" fn flags_changed(this: &AnyObject, _: Sel, event: *mut AnyObject) {
    // SAFETY: como `perform_key_equivalent`.
    unsafe {
        if let Some(sup) = wk() {
            let _: () = msg_send![super(this, sup), flagsChanged: event];
        }
        if let (Some(h), false) = (host(this), event.is_null()) {
            let _: () = msg_send![h, flagsChanged: event];
        }
    }
}

/// Con la página enfocada, los movimientos del ratón le llegan solo a ella (al que tiene el foco):
/// midterm también los necesita para lo que hay bajo el ratón en el resto de la ventana.
extern "C" fn mouse_moved(this: &AnyObject, _: Sel, event: *mut AnyObject) {
    // SAFETY: como `perform_key_equivalent`.
    unsafe {
        if let Some(sup) = wk() {
            let _: () = msg_send![super(this, sup), mouseMoved: event];
        }
        if !event.is_null() && has_focus(this) {
            if let Some(h) = host(this) {
                let _: () = msg_send![h, mouseMoved: event];
            }
        }
    }
}

extern "C" fn become_first_responder(this: &AnyObject, _: Sel) -> Bool {
    // SAFETY: como `perform_key_equivalent`.
    let ok: Bool = unsafe {
        let Some(sup) = wk() else { return Bool::NO };
        msg_send![super(this, sup), becomeFirstResponder]
    };
    if ok.as_bool() {
        send(this, Event::Focused);
    }
    ok
}

// ───────────────────────── MidtermWebDelegate ─────────────────────────

extern "C" fn nav_started(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    if let Some(s) = shared(view) {
        s.error.borrow_mut().take();
    }
    send(view, Event::Changed);
}

extern "C" fn nav_finished(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    send(view, Event::Changed);
}

extern "C" fn nav_failed(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject, error: *mut AnyObject) {
    // SAFETY: WebKit pasa un NSError vivo.
    let text = unsafe {
        error.as_ref().and_then(|e| {
            let code: isize = msg_send![e, code];
            if IGNORED_ERRORS.contains(&code) {
                return None;
            }
            let desc: *mut NSString = msg_send![e, localizedDescription];
            Some(desc.as_ref().map_or_else(|| format!("Error {code}"), |d| d.to_string()))
        })
    };
    let Some(text) = text else { return };
    if let Some(s) = shared(view) {
        *s.error.borrow_mut() = Some(text);
    }
    send(view, Event::Changed);
}

/// El proceso de la página ha muerto (memoria, un fallo): se recarga, como hace Safari.
extern "C" fn content_terminated(_this: &AnyObject, _: Sel, view: *mut AnyObject) {
    // SAFETY: WebKit pasa la vista viva, en el hilo principal.
    unsafe {
        if let Some(v) = view.as_ref() {
            let _: *mut AnyObject = msg_send![v, reload];
        }
    }
    send(view, Event::Changed);
}

/// `target="_blank"` y `window.open`: no se abre otra vista, se le pasa la dirección a la App.
extern "C" fn create_web_view(
    _this: &AnyObject,
    _: Sel,
    view: *mut AnyObject,
    _config: *mut AnyObject,
    action: *mut AnyObject,
    _features: *mut AnyObject,
) -> *mut AnyObject {
    // SAFETY: WebKit pasa un WKNavigationAction vivo.
    let url = unsafe {
        action.as_ref().and_then(|a| {
            let req: *mut AnyObject = msg_send![a, request];
            let url: *mut AnyObject = msg_send![req.as_ref()?, URL];
            url_string(url.as_ref()?)
        })
    };
    if let Some(url) = url.filter(|u| !u.is_empty() && u != "about:blank") {
        send(view, Event::Popup(url));
    }
    std::ptr::null_mut()
}

extern "C" fn observe(
    _this: &AnyObject,
    _: Sel,
    _key: *mut AnyObject,
    object: *mut AnyObject,
    _change: *mut AnyObject,
    _context: *mut c_void,
) {
    send(object, Event::Changed);
}

/// # Safety
/// `url` es un NSURL vivo.
unsafe fn url_string(url: &AnyObject) -> Option<String> {
    let s: *mut NSString = msg_send![url, absoluteString];
    s.as_ref().map(|s| s.to_string())
}

// ───────────────────────── WebView ─────────────────────────

/// Un navegador: la vista de WebKit y lo que se sabe de ella. Al soltarlo se quita de la ventana.
pub struct WebView {
    view: Retained<AnyObject>,
    shared: Rc<Shared>,
    /// El último sitio puesto (en puntos, con la y hacia abajo) y si se ve.
    frame: Cell<[f64; 4]>,
    shown: Cell<bool>,
}

impl WebView {
    /// Crea la vista del panel `pane`, sin poner aún en ninguna ventana. `None` si no se puede
    /// cargar WebKit. `bg`: color de lo que asoma más allá de la página (sRGB).
    pub fn new(pane: usize, bg: [f32; 4]) -> Option<WebView> {
        let cls = web_class()?;
        let delegate = delegate()?;
        let config_cls = AnyClass::get(c"WKWebViewConfiguration")?;
        // SAFETY: mensajes de WebKit y AppKit en el hilo principal, con objetos vivos y las firmas
        // de su API pública (lo que depende de la versión se pregunta antes).
        let view = unsafe {
            let config: Retained<AnyObject> = msg_send![config_cls, new];
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(320.0, 240.0));
            let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
            let view: Option<Retained<AnyObject>> = msg_send![alloc, initWithFrame: frame, configuration: &*config];
            let view = view?;
            let _: () = msg_send![&*view, setNavigationDelegate: &*delegate];
            let _: () = msg_send![&*view, setUIDelegate: &*delegate];
            let _: () = msg_send![&*view, setAllowsBackForwardNavigationGestures: true];
            let _: () = msg_send![&*view, setAllowsMagnification: true];
            if responds(&view, sel!(setInspectable:)) {
                let _: () = msg_send![&*view, setInspectable: true];
            }
            if responds(&view, sel!(setUnderPageBackgroundColor:)) {
                let [r, g, b, _] = bg.map(|v| v.clamp(0.0, 1.0) as f64);
                let color: *mut AnyObject =
                    msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: 1.0f64];
                let _: () = msg_send![&*view, setUnderPageBackgroundColor: color];
            }
            for key in OBSERVED {
                let key = NSString::from_str(key);
                let none: *mut c_void = std::ptr::null_mut();
                let _: () = msg_send![&*view, addObserver: &*delegate, forKeyPath: &*key, options: 0usize, context: none];
            }
            view
        };
        let shared = Rc::new(Shared { pane, error: RefCell::new(None), pending: Cell::new(false) });
        VIEWS.with(|v| v.borrow_mut().insert(ptr(&view), shared.clone()));
        Some(WebView { view, shared, frame: Cell::new([0.0; 4]), shown: Cell::new(false) })
    }

    /// La pone en la vista de la ventana `host` (la de winit), en `frame` (puntos, desde arriba a
    /// la izquierda: la vista de winit está volteada).
    pub fn place(&self, host: &AnyObject, frame: [f64; 4]) {
        // SAFETY: vistas vivas, hilo principal.
        unsafe {
            if self.frame.get() != frame {
                self.frame.set(frame);
                let r = NSRect::new(NSPoint::new(frame[0], frame[1]), NSSize::new(frame[2], frame[3]));
                let _: () = msg_send![&*self.view, setFrame: r];
            }
            let sup: *mut AnyObject = msg_send![&*self.view, superview];
            if !std::ptr::eq(sup, host) {
                let _: () = msg_send![host, addSubview: &*self.view];
            }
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
        // SAFETY: vista viva, hilo principal (la sigue reteniendo `self.view`).
        unsafe {
            let _: () = msg_send![&*self.view, removeFromSuperview];
        }
    }

    pub fn shown(&self) -> bool {
        self.shown.get()
    }

    /// Está en la vista `host` (la ventana de winit).
    pub fn in_host(&self, host: &AnyObject) -> bool {
        // SAFETY: vista viva, hilo principal.
        let sup: *mut AnyObject = unsafe { msg_send![&*self.view, superview] };
        std::ptr::eq(sup, host)
    }

    pub fn focused(&self) -> bool {
        // SAFETY: vista viva, hilo principal.
        unsafe { has_focus(&self.view) }
    }

    /// Le da el foco del teclado (si se ve).
    pub fn focus(&self) {
        if !self.shown.get() || self.focused() {
            return;
        }
        // SAFETY: vista y ventana vivas, hilo principal.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            if let Some(w) = window.as_ref() {
                let _: bool = msg_send![w, makeFirstResponder: &*self.view];
            }
        }
    }

    /// Si tiene el foco, se lo devuelve a la vista de winit.
    pub fn unfocus(&self) {
        if !self.focused() {
            return;
        }
        // SAFETY: vistas y ventana vivas, hilo principal.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            if let (Some(w), Some(h)) = (window.as_ref(), host(&self.view)) {
                let _: bool = msg_send![w, makeFirstResponder: h];
            }
        }
    }

    pub fn load(&self, url: &str) {
        self.shared.error.borrow_mut().take();
        // SAFETY: objetos de Foundation y WebKit vivos, hilo principal.
        unsafe {
            let s = NSString::from_str(url);
            let u: *mut AnyObject = msg_send![class!(NSURL), URLWithString: &*s];
            let Some(u) = u.as_ref() else { return };
            let req: *mut AnyObject = msg_send![class!(NSURLRequest), requestWithURL: u];
            let Some(req) = req.as_ref() else { return };
            let _: *mut AnyObject = msg_send![&*self.view, loadRequest: req];
        }
    }

    /// Recarga. Sin página cargada (falló la primera), vuelve a pedir `url`.
    pub fn reload(&self, url: &str) {
        if self.url().is_none() {
            self.load(url);
            return;
        }
        self.shared.error.borrow_mut().take();
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, reload];
        }
    }

    pub fn stop(&self) {
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let _: () = msg_send![&*self.view, stopLoading];
        }
    }

    pub fn back(&self) {
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, goBack];
        }
    }

    pub fn forward(&self) {
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, goForward];
        }
    }

    pub fn title(&self) -> Option<String> {
        // SAFETY: vista viva, hilo principal.
        let t: *mut NSString = unsafe { msg_send![&*self.view, title] };
        unsafe { t.as_ref() }.map(|t| t.to_string()).filter(|t| !t.trim().is_empty())
    }

    pub fn url(&self) -> Option<String> {
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let u: *mut AnyObject = msg_send![&*self.view, URL];
            url_string(u.as_ref()?)
        }
    }

    pub fn loading(&self) -> bool {
        // SAFETY: vista viva, hilo principal.
        unsafe { msg_send![&*self.view, isLoading] }
    }

    /// Lo cargado, de 0 a 1.
    pub fn progress(&self) -> f64 {
        // SAFETY: vista viva, hilo principal.
        unsafe { msg_send![&*self.view, estimatedProgress] }
    }

    pub fn can_back(&self) -> bool {
        // SAFETY: vista viva, hilo principal.
        unsafe { msg_send![&*self.view, canGoBack] }
    }

    pub fn can_forward(&self) -> bool {
        // SAFETY: vista viva, hilo principal.
        unsafe { msg_send![&*self.view, canGoForward] }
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
        // SAFETY: vista viva, hilo principal (`pageZoom` es de macOS 11).
        unsafe { msg_send![&*self.view, pageZoom] }
    }

    pub fn set_zoom(&self, z: f64) {
        // SAFETY: como `zoom`.
        unsafe {
            let _: () = msg_send![&*self.view, setPageZoom: z];
        }
    }

    /// Abre el inspector web (el de Safari) junto a la página. false si esta versión de WebKit no
    /// deja (es API privada: se pregunta antes).
    pub fn inspect(&self) -> bool {
        // SAFETY: vista viva, hilo principal; los selectores se comprueban antes de usarlos.
        unsafe {
            if !responds(&self.view, sel!(_inspector)) {
                return false;
            }
            let inspector: *mut AnyObject = msg_send![&*self.view, _inspector];
            let Some(i) = inspector.as_ref() else { return false };
            if !responds(i, sel!(show)) {
                return false;
            }
            let _: () = msg_send![i, show];
            true
        }
    }
}

#[cfg(feature = "bench")]
impl WebView {
    /// Banco: que WebKit pinte aunque la ventana esté tapada (la del banco suele estarlo).
    pub fn ignore_occlusion(&self) {
        // SAFETY: vista viva, hilo principal; el selector (privado) se comprueba antes.
        unsafe {
            if responds(&self.view, sel!(_setWindowOcclusionDetectionEnabled:)) {
                let _: () = msg_send![&*self.view, _setWindowOcclusionDetectionEnabled: false];
            }
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        self.unfocus();
        // SAFETY: vista y delegado vivos, hilo principal: se deja de observar antes de soltarla.
        unsafe {
            if let Some(d) = DELEGATE.with(|d| d.get().cloned().flatten()) {
                for key in OBSERVED {
                    let key = NSString::from_str(key);
                    let _: () = msg_send![&*self.view, removeObserver: &*d, forKeyPath: &*key];
                }
            }
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![&*self.view, setNavigationDelegate: none];
            let _: () = msg_send![&*self.view, setUIDelegate: none];
            let _: () = msg_send![&*self.view, stopLoading];
            let _: () = msg_send![&*self.view, removeFromSuperview];
        }
        VIEWS.with(|v| v.borrow_mut().remove(&ptr(&self.view)));
    }
}

fn ptr(view: &AnyObject) -> usize {
    view as *const AnyObject as usize
}

/// # Safety
/// `obj` es un objeto vivo.
unsafe fn responds(obj: &AnyObject, sel: Sel) -> bool {
    msg_send![obj, respondsToSelector: sel]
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
