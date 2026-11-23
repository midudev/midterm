//! WebKit: la vista del navegador (`WKWebView`) y las clases que hacen falta, creadas en tiempo
//! de ejecución (`objc2-web-kit` marca como `unsafe` todos sus métodos):
//!
//! - `MidtermWebView`, subclase de `WKWebView` que devuelve a la vista de la ventana los atajos
//!   que no son de la página (los decide `set_key_filter`) y le sigue contando los modificadores
//!   y el ratón mientras la página tiene el foco.
//! - `MidtermWebDelegate`, delegado de navegación y de interfaz de todas las vistas, que además
//!   observa (KVO) el título, la dirección y la carga, y recibe los mensajes de la consola.
//!
//! Lo que pasa en una vista llega como `Event` a quien diga `set_handler`, con el `View::id`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::OnceLock;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel, MainThreadMarker};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

/// Lo que pasa en una vista.
#[derive(Debug)]
pub enum Event {
    /// Empieza a cargar otra página.
    Started,
    /// La página nueva ha empezado a llegar (con su dirección).
    Committed(Option<String>),
    /// Ha cambiado el título, la dirección, la carga o el progreso, o ha terminado de cargar.
    Changed,
    /// No se ha podido cargar: el código y el mensaje del error.
    Failed { code: isize, text: String },
    /// La página quiere abrir otra ventana (`target="_blank"`, `window.open`) con esa dirección.
    Popup(String),
    /// Un mensaje de la página para el manejador de la consola (texto).
    Console(String),
    /// La página ha tomado el foco (un clic en ella).
    Focused,
}

/// Propiedades del `WKWebView` que se observan.
const OBSERVED: [&str; 6] = ["title", "URL", "loading", "estimatedProgress", "canGoBack", "canGoForward"];

type Handler = Rc<dyn Fn(usize, Event)>;
/// Modificadores (`NSEventModifierFlags`), código de tecla y caracteres sin modificadores: si
/// la tecla es de midterm aunque la página tenga el foco.
type KeyFilter = fn(usize, u16, &str) -> bool;

static KEYS: OnceLock<KeyFilter> = OnceLock::new();

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    /// El delegado, uno para todas las vistas (se crea con la primera).
    static DELEGATE: OnceCell<Option<Retained<AnyObject>>> = const { OnceCell::new() };
}

/// Quién recibe lo que pasa en las vistas. Se llama en el hilo principal, mientras AppKit reparte
/// un evento: debe limitarse a encolar.
pub fn set_handler(f: impl Fn(usize, Event) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Rc::new(f)));
}

/// Qué teclas son de midterm aunque la página tenga el foco. Solo vale la primera vez.
pub fn set_key_filter(f: KeyFilter) {
    let _ = KEYS.set(f);
}

fn emit(view: *const AnyObject, ev: Event) {
    let h = HANDLER.with(|h| h.borrow().clone());
    if let Some(h) = h {
        h(view as usize, ev);
    }
}

/// Carga WebKit (una vez) y devuelve `WKWebView`.
fn wk() -> Option<&'static AnyClass> {
    static WK: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *WK.get_or_init(|| {
        // SAFETY: cargar un framework del sistema; sus inicializadores son los de cualquier app que
        // lo enlace.
        let h = unsafe {
            libc::dlopen(
                c"/System/Library/Frameworks/WebKit.framework/WebKit".as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_GLOBAL,
            )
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
                    // SAFETY: las firmas son las de WKNavigationDelegate, WKUIDelegate,
                    // WKScriptMessageHandler y `observeValueForKeyPath:ofObject:change:context:`.
                    unsafe {
                        b.add_method(
                            sel!(webView:didStartProvisionalNavigation:),
                            nav_started as extern "C" fn(_, _, _, _),
                        );
                        b.add_method(sel!(webView:didCommitNavigation:), nav_committed as extern "C" fn(_, _, _, _));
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
                        b.add_method(
                            sel!(userContentController:didReceiveScriptMessage:),
                            script_message as extern "C" fn(_, _, _, _),
                        );
                    }
                    if let Some(p) = AnyProtocol::get(c"WKScriptMessageHandler") {
                        b.add_protocol(p);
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

// ───────────────────────── MidtermWebView ─────────────────────────

/// La vista (o algo dentro de ella) tiene el foco del teclado de su ventana.
///
/// # Safety
/// `view` es un NSView vivo y esto corre en el hilo principal.
unsafe fn has_focus(view: &AnyObject) -> bool {
    // SAFETY: lo que pide la función.
    unsafe {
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
}

/// La vista de la ventana en la que está la del navegador.
///
/// # Safety
/// Como `has_focus`.
unsafe fn host(view: &AnyObject) -> Option<&AnyObject> {
    // SAFETY: lo que pide la función.
    let sup: *mut AnyObject = unsafe { msg_send![view, superview] };
    // SAFETY: si no es nula, la supervista vive mientras `view` esté en ella.
    unsafe { sup.as_ref() }
}

/// La tecla es de midterm (según `set_key_filter`).
///
/// # Safety
/// `event` es un NSEvent de teclado.
unsafe fn event_for_midterm(event: &AnyObject) -> bool {
    let Some(filter) = KEYS.get() else { return false };
    // SAFETY: propiedades de un NSEvent de teclado.
    let (flags, code, chars): (usize, u16, *mut NSString) = unsafe {
        (msg_send![event, modifierFlags], msg_send![event, keyCode], msg_send![event, charactersIgnoringModifiers])
    };
    // SAFETY: si no es nula, una cadena viva mientras dura el evento.
    let chars = unsafe { chars.as_ref() }.map(|s| s.to_string()).unwrap_or_default();
    filter(flags, code, &chars)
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
        emit(this, Event::Focused);
    }
    ok
}

// ───────────────────────── MidtermWebDelegate ─────────────────────────

extern "C" fn nav_started(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    emit(view, Event::Started);
}

extern "C" fn nav_committed(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    // SAFETY: WebKit pasa la vista viva, en el hilo principal.
    let url = unsafe {
        view.as_ref().and_then(|v| {
            let u: *mut AnyObject = msg_send![v, URL];
            url_string(u.as_ref()?)
        })
    };
    emit(view, Event::Committed(url));
}

extern "C" fn nav_finished(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    emit(view, Event::Changed);
}

extern "C" fn nav_failed(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject, error: *mut AnyObject) {
    // SAFETY: WebKit pasa un NSError vivo.
    let failed = unsafe {
        error.as_ref().map(|e| {
            let code: isize = msg_send![e, code];
            let desc: *mut NSString = msg_send![e, localizedDescription];
            (code, desc.as_ref().map_or_else(|| format!("Error {code}"), |d| d.to_string()))
        })
    };
    if let Some((code, text)) = failed {
        emit(view, Event::Failed { code, text });
    }
}

/// El proceso de la página ha muerto (memoria, un fallo): se recarga, como hace Safari.
extern "C" fn content_terminated(_this: &AnyObject, _: Sel, view: *mut AnyObject) {
    // SAFETY: WebKit pasa la vista viva, en el hilo principal.
    unsafe {
        if let Some(v) = view.as_ref() {
            let _: *mut AnyObject = msg_send![v, reload];
        }
    }
    emit(view, Event::Changed);
}

/// `target="_blank"` y `window.open`: no se abre otra vista, se avisa con la dirección.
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
    if let Some(url) = url {
        emit(view, Event::Popup(url));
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
    emit(object, Event::Changed);
}

/// Un mensaje de la página para el manejador de la consola.
extern "C" fn script_message(_this: &AnyObject, _: Sel, _ucc: *mut AnyObject, message: *mut AnyObject) {
    // SAFETY: WebKit pasa un WKScriptMessage vivo, en el hilo principal.
    unsafe {
        let Some(m) = message.as_ref() else { return };
        let view: *mut AnyObject = msg_send![m, webView];
        let body: *mut AnyObject = msg_send![m, body];
        if let Some(body) = body.as_ref().and_then(|b| ns_string(b)) {
            emit(view, Event::Console(body));
        }
    }
}

/// El texto de un NSString (`None` si es otra cosa).
///
/// # Safety
/// `obj` es un objeto vivo.
unsafe fn ns_string(obj: &AnyObject) -> Option<String> {
    // SAFETY: cualquier objeto responde a `isKindOfClass:`; si es un NSString, se lee como tal.
    unsafe {
        let is: bool = msg_send![obj, isKindOfClass: class!(NSString)];
        is.then(|| (*(obj as *const AnyObject).cast::<NSString>()).to_string())
    }
}

/// # Safety
/// `url` es un NSURL vivo.
unsafe fn url_string(url: &AnyObject) -> Option<String> {
    // SAFETY: `absoluteString` de un NSURL.
    unsafe {
        let s: *mut NSString = msg_send![url, absoluteString];
        s.as_ref().map(|s| s.to_string())
    }
}

/// # Safety
/// `obj` es un objeto vivo.
unsafe fn responds(obj: &AnyObject, sel: Sel) -> bool {
    // SAFETY: cualquier objeto responde a `respondsToSelector:`.
    unsafe { msg_send![obj, respondsToSelector: sel] }
}

// ───────────────────────── View ─────────────────────────

/// Una vista de WebKit (`MidtermWebView`). Solo existe en el hilo principal. Al soltarla deja de
/// observarse y se quita de la ventana.
pub struct View {
    view: Retained<AnyObject>,
    /// Nombre del manejador de la consola (ver `View::new`).
    console: String,
}

impl View {
    /// Una vista nueva, sin poner aún en ninguna ventana. `bg`: color (sRGB) de lo que asoma más
    /// allá de la página. `script` se inyecta al empezar cada documento del marco principal, y lo
    /// que mande al manejador `console` (`webkit.messageHandlers.<console>.postMessage`) llega
    /// como `Event::Console`. `None` fuera del hilo principal o si no se puede cargar WebKit.
    pub fn new(bg: [f64; 3], script: &str, console: &str) -> Option<View> {
        MainThreadMarker::new()?;
        let cls = web_class()?;
        let delegate = delegate()?;
        let config_cls = AnyClass::get(c"WKWebViewConfiguration")?;
        // SAFETY: mensajes de WebKit y AppKit en el hilo principal, con objetos vivos y las firmas
        // de su API pública (lo que depende de la versión se pregunta antes).
        let view = unsafe {
            let config: Retained<AnyObject> = msg_send![config_cls, new];
            // Configurar antes de `initWithFrame:configuration:` porque WebKit copia `config`.
            // Añadir `Version/… Safari/…` al User-Agent evita que CDNs y proxies rechacen
            // imágenes o fallen al negociar formatos (WebP/AVIF) con un WKWebView sin Safari.
            if responds(&config, sel!(setApplicationNameForUserAgent:)) {
                let ua = NSString::from_str("Version/18.4 Safari/605.1.15");
                let _: () = msg_send![&*config, setApplicationNameForUserAgent: &*ua];
            }
            // No forzar HTTPS en servidores locales o recursos HTTP de desarrollo.
            if responds(&config, sel!(setUpgradeKnownHostsToHTTPS:)) {
                let _: () = msg_send![&*config, setUpgradeKnownHostsToHTTPS: false];
            }
            add_console(&config, &delegate, script, console);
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
                let [r, g, b] = bg.map(|v| v.clamp(0.0, 1.0));
                let color: *mut AnyObject =
                    msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: 1.0f64];
                let _: () = msg_send![&*view, setUnderPageBackgroundColor: color];
            }
            for key in OBSERVED {
                let key = NSString::from_str(key);
                let none: *mut c_void = std::ptr::null_mut();
                let _: () =
                    msg_send![&*view, addObserver: &*delegate, forKeyPath: &*key, options: 0usize, context: none];
            }
            view
        };
        Some(View { view, console: console.to_string() })
    }

    /// Identificador de la vista: el que llega con sus `Event`.
    pub fn id(&self) -> usize {
        &*self.view as *const AnyObject as usize
    }

    /// Su sitio dentro de la vista que la contiene, en puntos.
    pub fn set_frame(&self, [x, y, w, h]: [f64; 4]) {
        let r = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        // SAFETY: vista viva, hilo principal (la vista no sale de él).
        unsafe {
            let _: () = msg_send![&*self.view, setFrame: r];
        }
    }

    /// Está dentro de `host`.
    pub fn is_in(&self, host: &NSView) -> bool {
        // SAFETY: vista viva, hilo principal; solo se compara el puntero.
        let sup: *mut AnyObject = unsafe { msg_send![&*self.view, superview] };
        std::ptr::eq(sup.cast_const(), (host as *const NSView).cast::<AnyObject>())
    }

    /// La pone dentro de `host`.
    pub fn add_to(&self, host: &NSView) {
        // SAFETY: vistas vivas, hilo principal.
        unsafe {
            let _: () = msg_send![host, addSubview: &*self.view];
        }
    }

    /// La quita de la vista en la que esté.
    pub fn remove(&self) {
        // SAFETY: vista viva, hilo principal (la sigue reteniendo `self.view`).
        unsafe {
            let _: () = msg_send![&*self.view, removeFromSuperview];
        }
    }

    /// La vista (o algo dentro de ella) tiene el foco del teclado de su ventana.
    pub fn focused(&self) -> bool {
        // SAFETY: vista viva, hilo principal.
        unsafe { has_focus(&self.view) }
    }

    /// Le da el foco del teclado.
    pub fn focus(&self) {
        // SAFETY: vista y ventana vivas, hilo principal.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            if let Some(w) = window.as_ref() {
                let _: bool = msg_send![w, makeFirstResponder: &*self.view];
            }
        }
    }

    /// Le da el foco a la vista que la contiene.
    pub fn focus_host(&self) {
        // SAFETY: vistas y ventana vivas, hilo principal.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            if let (Some(w), Some(h)) = (window.as_ref(), host(&self.view)) {
                let _: bool = msg_send![w, makeFirstResponder: h];
            }
        }
    }

    pub fn load(&self, url: &str) {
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

    pub fn reload(&self) {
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
        // SAFETY: vista viva, hilo principal; el título es un NSString (o nil).
        unsafe {
            let t: *mut NSString = msg_send![&*self.view, title];
            t.as_ref().map(|t| t.to_string())
        }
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

    /// Pruebas: que WebKit pinte aunque la ventana esté tapada.
    pub fn ignore_occlusion(&self) {
        // SAFETY: vista viva, hilo principal; el selector (privado) se comprueba antes.
        unsafe {
            if responds(&self.view, sel!(_setWindowOcclusionDetectionEnabled:)) {
                let _: () = msg_send![&*self.view, _setWindowOcclusionDetectionEnabled: false];
            }
        }
    }

    /// Captura lo que se ve de la página, en PNG con un píxel por píxel CSS. `done` se llama una
    /// vez, en el hilo principal.
    pub fn snapshot(&self, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        let Some(cls) = AnyClass::get(c"WKSnapshotConfiguration") else {
            return done(Err("This WebKit cannot take snapshots.".into()));
        };
        let done = Cell::new(Some(done));
        let block = RcBlock::new(move |image: *mut AnyObject, error: *mut AnyObject| {
            let Some(done) = done.take() else { return };
            // SAFETY: WebKit pasa un NSImage o un NSError vivos, en el hilo principal.
            let r = unsafe {
                match (image.as_ref(), error.as_ref()) {
                    (Some(img), _) => png_of(img).ok_or_else(|| "Could not encode the snapshot.".to_string()),
                    (None, Some(e)) => Err(error_text(e)),
                    (None, None) => Err("WebKit returned no snapshot.".into()),
                }
            };
            done(r);
        });
        // SAFETY: vista viva, hilo principal; `snapshotWidth` es un NSNumber en puntos. WebKit
        // llama al bloque en el hilo principal.
        unsafe {
            let config: Retained<AnyObject> = msg_send![cls, new];
            let window: *mut AnyObject = msg_send![&*self.view, window];
            let scale: f64 = window.as_ref().map_or(1.0, |w| msg_send![w, backingScaleFactor]);
            let bounds: NSRect = msg_send![&*self.view, bounds];
            let width: *mut AnyObject =
                msg_send![class!(NSNumber), numberWithDouble: bounds.size.width / scale.max(1.0)];
            let _: () = msg_send![&*config, setSnapshotWidth: width];
            let _: () = msg_send![&*self.view, takeSnapshotWithConfiguration: &*config, completionHandler: &*block];
        }
    }

    /// Ejecuta en la página el cuerpo de una función asíncrona (`return`, `await`) y devuelve lo
    /// que devuelva, como texto. Si un cuerpo no es JavaScript válido (`SyntaxError`, que salta
    /// antes de ejecutar nada), prueba el siguiente. `done` se llama una vez, en el hilo principal.
    pub fn eval(&self, bodies: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
        run_js(self.view.clone(), bodies.into(), Box::new(done));
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: vista y delegado vivos, hilo principal: se deja de observar antes de soltarla.
        unsafe {
            if let Some(d) = DELEGATE.with(|d| d.get().cloned().flatten()) {
                for key in OBSERVED {
                    let key = NSString::from_str(key);
                    let _: () = msg_send![&*self.view, removeObserver: &*d, forKeyPath: &*key];
                }
            }
            let config: *mut AnyObject = msg_send![&*self.view, configuration];
            if let Some(c) = config.as_ref() {
                let ucc: *mut AnyObject = msg_send![c, userContentController];
                if let Some(ucc) = ucc.as_ref() {
                    let name = NSString::from_str(&self.console);
                    let _: () = msg_send![ucc, removeScriptMessageHandlerForName: &*name];
                }
            }
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![&*self.view, setNavigationDelegate: none];
            let _: () = msg_send![&*self.view, setUIDelegate: none];
            let _: () = msg_send![&*self.view, stopLoading];
            let _: () = msg_send![&*self.view, removeFromSuperview];
        }
    }
}

type JsDone = Box<dyn FnOnce(Result<String, String>)>;

fn run_js(view: Retained<AnyObject>, mut bodies: VecDeque<String>, done: JsDone) {
    let sel = sel!(callAsyncJavaScript:arguments:inFrame:inContentWorld:completionHandler:);
    let world = AnyClass::get(c"WKContentWorld");
    // SAFETY: vista viva, hilo principal.
    let Some(world) = world.filter(|_| unsafe { responds(&view, sel) }) else {
        return done(Err("This WebKit cannot run JavaScript for midterm.".into()));
    };
    let Some(body) = bodies.pop_front() else { return done(Err("Nothing to run.".into())) };
    let state = Cell::new(Some((done, bodies)));
    let target = view.clone();
    let block = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
        let Some((done, rest)) = state.take() else { return };
        // SAFETY: WebKit pasa objetos vivos (o nulos), en el hilo principal.
        let r = unsafe {
            match (error.as_ref(), result.as_ref()) {
                (Some(e), _) => {
                    let msg = error_text(e);
                    if msg.contains("SyntaxError") && !rest.is_empty() {
                        return run_js(target.clone(), rest, done);
                    }
                    Err(msg)
                },
                (None, Some(v)) => Ok(ns_string(v).unwrap_or_else(|| {
                    let d: *mut NSString = msg_send![v, description];
                    d.as_ref().map(|d| d.to_string()).unwrap_or_default()
                })),
                (None, None) => Ok("undefined".into()),
            }
        };
        done(r);
    });
    // SAFETY: vista viva, hilo principal; argumentos y marco nulos son el marco principal sin
    // argumentos. WebKit llama al bloque en el hilo principal.
    unsafe {
        let world: *mut AnyObject = msg_send![world, pageWorld];
        let src = NSString::from_str(&body);
        let none: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![
            &*view,
            callAsyncJavaScript: &*src,
            arguments: none,
            inFrame: none,
            inContentWorld: world,
            completionHandler: &*block
        ];
    }
}

/// Pone `script` y el manejador `name` en la configuración de una vista nueva.
///
/// # Safety
/// Objetos vivos, hilo principal.
unsafe fn add_console(config: &AnyObject, delegate: &AnyObject, script: &str, name: &str) {
    let Some(script_cls) = AnyClass::get(c"WKUserScript") else { return };
    // SAFETY: métodos de WKWebViewConfiguration, WKUserScript y WKUserContentController.
    unsafe {
        let ucc: *mut AnyObject = msg_send![config, userContentController];
        let Some(ucc) = ucc.as_ref() else { return };
        let src = NSString::from_str(script);
        let alloc: Allocated<AnyObject> = msg_send![script_cls, alloc];
        // WKUserScriptInjectionTimeAtDocumentStart; solo el marco principal (no los anuncios y demás).
        let script: Option<Retained<AnyObject>> =
            msg_send![alloc, initWithSource: &*src, injectionTime: 0isize, forMainFrameOnly: true];
        let Some(script) = script else { return };
        let _: () = msg_send![ucc, addUserScript: &*script];
        let name = NSString::from_str(name);
        let _: () = msg_send![ucc, addScriptMessageHandler: delegate, name: &*name];
    }
}

/// Un NSImage en PNG (con los píxeles de su mejor representación).
///
/// # Safety
/// `img` es un NSImage vivo; hilo principal.
unsafe fn png_of(img: &AnyObject) -> Option<Vec<u8>> {
    // SAFETY: métodos de NSImage, NSBitmapImageRep, NSDictionary y NSData; los bytes viven lo que
    // los datos, y se copian antes de soltarlos.
    unsafe {
        let tiff: *mut AnyObject = msg_send![img, TIFFRepresentation];
        let rep: *mut AnyObject = msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff.as_ref()?];
        let props: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
        // NSBitmapImageFileTypePNG.
        let png: *mut AnyObject = msg_send![rep.as_ref()?, representationUsingType: 4usize, properties: props];
        let png = png.as_ref()?;
        let len: usize = msg_send![png, length];
        let bytes: *const u8 = msg_send![png, bytes];
        (!bytes.is_null()).then(|| std::slice::from_raw_parts(bytes, len).to_vec())
    }
}

/// El mensaje de un NSError de WebKit: el de la excepción de JavaScript si lo hay.
///
/// # Safety
/// `e` es un NSError vivo.
unsafe fn error_text(e: &AnyObject) -> String {
    // SAFETY: métodos de NSError y NSDictionary.
    unsafe {
        let info: *mut AnyObject = msg_send![e, userInfo];
        if let Some(info) = info.as_ref() {
            let key = NSString::from_str("WKJavaScriptExceptionMessage");
            let m: *mut AnyObject = msg_send![info, objectForKey: &*key];
            if let Some(m) = m.as_ref().and_then(|m| ns_string(m)) {
                return m;
            }
        }
        let d: *mut NSString = msg_send![e, localizedDescription];
        d.as_ref().map(|d| d.to_string()).unwrap_or_else(|| "Unknown error.".into())
    }
}

#[cfg(test)]
mod tests {
    use objc2::sel;

    #[test]
    fn webkit_classes_register() {
        let view = super::web_class().expect("MidtermWebView");
        assert!(view.instance_method(sel!(performKeyEquivalent:)).is_some());
        let delegate = super::delegate().expect("MidtermWebDelegate");
        assert!(delegate.class().instance_method(sel!(webView:didFinishNavigation:)).is_some());
    }
}
