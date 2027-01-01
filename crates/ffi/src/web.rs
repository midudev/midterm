//! WebKit: la vista del navegador (`WKWebView`) y las clases que hacen falta, creadas en tiempo
//! de ejecución (`objc2-web-kit` marca como `unsafe` todos sus métodos):
//!
//! - `MidtermWebView`, subclase de `WKWebView` que devuelve a la vista de la ventana los atajos
//!   que no son de la página (los decide `set_key_filter`) y le sigue contando los modificadores
//!   y el ratón mientras la página tiene el foco.
//! - `MidtermWebDelegate`, delegado de navegación y de interfaz de todas las vistas, que además
//!   observa (KVO) el título, la dirección y la carga, y recibe los mensajes de la consola.
//!
//! Sus métodos son `extern "C-unwind"`: llaman a los de WebKit y AppKit, que pueden lanzar una
//! excepción de Objective-C.
//!
//! Lo que pasa en una vista llega como `Event` a quien diga `set_handler`, con el `View::id`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use block2::{DynBlock, RcBlock};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel, MainThreadMarker};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSProcessInfo, NSRange, NSRect, NSSize, NSString};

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
    /// El proceso de la página se ha cerrado varias veces seguidas: ya no se recarga sola.
    Crashed,
    /// La página quiere abrir otra ventana (`target="_blank"`, `window.open`) con esa dirección.
    Popup(String),
    /// Un mensaje de la página para el manejador de la consola (texto).
    Console(String),
    /// Un mensaje del selector visual («Apunta y pide») desde el mundo aislado (`defaultClientWorld`).
    Picker(String),
    /// La página ha tomado el foco (un clic en ella).
    Focused,
}

/// Nombre del manejador aislado para el selector visual (inaccesible para los scripts de la página).
const PICKER_HANDLER: &str = "midtermPicker";

/// Propiedades del `WKWebView` que se observan.
const OBSERVED: [&str; 6] = ["title", "URL", "loading", "estimatedProgress", "canGoBack", "canGoForward"];

type Handler = Rc<dyn Fn(usize, Event)>;
/// Modificadores (`NSEventModifierFlags`), código de tecla y caracteres sin modificadores: si
/// la tecla es de midterm aunque la página tenga el foco.
type KeyFilter = fn(usize, u16, &str) -> bool;

static KEYS: OnceLock<KeyFilter> = OnceLock::new();

#[derive(Default)]
struct NavState {
    /// Última petición principal vista en `decidePolicyForNavigationAction:` (para conservar
    /// método y cabeceras al reescribir una respuesta local con `upgrade-insecure-requests`).
    last_request: Option<Retained<AnyObject>>,
    /// Generación actual: al cambiar de navegación, parar o soltar la vista se incrementa para
    /// descartar cualquier reescritura en curso.
    gen: u64,
    /// Hay una descarga en curso para reescribir la CSP local (mantiene `View::loading()` a true).
    rewriting: bool,
    /// Tarea `NSURLSessionDataTask` en curso para la reescritura.
    task: Option<Retained<AnyObject>>,
    /// URL que debe dejar pasar `decidePolicyForNavigationAction:` una vez sin interceptar
    /// (por ejemplo, una descarga `Content-Disposition: attachment`).
    bypass_once: Option<String>,
    /// La vista ya ha pintado un documento real: hasta entonces `drawsBackground` está apagado
    /// para que WebKit no dé un destello blanco al abrir el navegador.
    painted: bool,
    /// Cuándo se ha cerrado de golpe el proceso de la página, lo reciente (`may_reload`).
    crashes: VecDeque<Instant>,
    /// True si la última navegación principal procede de otro origen (para respetar `SameSite=Strict`).
    last_cross_site: bool,
    /// El host de la última carga pedida por midterm (`View::load`), hasta que WebKit pregunta por
    /// ella: como origen de esa navegación da la página que haya abierta.
    asked_host: Option<String>,
}

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    /// El delegado, uno para todas las vistas (se crea con la primera).
    static DELEGATE: OnceCell<Option<Retained<AnyObject>>> = const { OnceCell::new() };
    /// Estado de navegación por vista (para reescribir CSP local sin `upgrade-insecure-requests`).
    static NAV: RefCell<HashMap<usize, NavState>> = RefCell::new(HashMap::new());
    /// Orígenes locales `(host, puerto)` que sabemos que envían `upgrade-insecure-requests`:
    /// en las navegaciones siguientes se interceptan antes de que WebKit abra la petición,
    /// haciendo una sola petición al servidor local en lugar de dos.
    static UIR_ORIGINS: RefCell<HashSet<(String, u16)>> = RefCell::new(HashSet::new());
    /// Sesión efímera de `NSURLSession` que entrega las respuestas en el hilo principal.
    static LOCAL_SESSION: OnceCell<Option<Retained<AnyObject>>> = const { OnceCell::new() };
    /// Lo que tapa cada vista desde encima (ver `View::set_holes`), en puntos de la vista que la
    /// contiene: ahí no se ve ni recibe el ratón.
    static HOLES: RefCell<HashMap<usize, Vec<NSRect>>> = RefCell::new(HashMap::new());
    /// La vista a la que midterm está dando el foco ahora mismo (`View::focus`), o 0.
    static FOCUSING: Cell<usize> = const { Cell::new(0) };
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
            b.add_method(sel!(performKeyEquivalent:), perform_key_equivalent as extern "C-unwind" fn(_, _, _) -> _);
            b.add_method(sel!(keyDown:), key_down as extern "C-unwind" fn(_, _, _));
            b.add_method(sel!(doCommandBySelector:), do_command as extern "C-unwind" fn(_, _, _));
            b.add_method(sel!(flagsChanged:), flags_changed as extern "C-unwind" fn(_, _, _));
            b.add_method(sel!(mouseMoved:), mouse_moved as extern "C-unwind" fn(_, _, _));
            b.add_method(sel!(hitTest:), hit_test as extern "C-unwind" fn(_, _, _) -> _);
            b.add_method(sel!(becomeFirstResponder), become_first_responder as extern "C-unwind" fn(_, _) -> _);
            b.add_method(sel!(midtermReturnFocus), return_focus as extern "C-unwind" fn(_, _));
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
                            sel!(webView:decidePolicyForNavigationAction:decisionHandler:),
                            decide_nav_action as extern "C-unwind" fn(_, _, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:decidePolicyForNavigationResponse:decisionHandler:),
                            decide_nav_response as extern "C-unwind" fn(_, _, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:didReceiveAuthenticationChallenge:completionHandler:),
                            auth_challenge as extern "C-unwind" fn(_, _, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:didStartProvisionalNavigation:),
                            nav_started as extern "C-unwind" fn(_, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:didCommitNavigation:),
                            nav_committed as extern "C-unwind" fn(_, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:didFinishNavigation:),
                            nav_finished as extern "C-unwind" fn(_, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:didFailNavigation:withError:),
                            nav_failed as extern "C-unwind" fn(_, _, _, _, _),
                        );
                        b.add_method(
                            sel!(webView:didFailProvisionalNavigation:withError:),
                            nav_failed as extern "C-unwind" fn(_, _, _, _, _),
                        );
                        b.add_method(
                            sel!(webViewWebContentProcessDidTerminate:),
                            content_terminated as extern "C-unwind" fn(_, _, _),
                        );
                        b.add_method(
                            sel!(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:),
                            create_web_view as extern "C-unwind" fn(_, _, _, _, _, _) -> _,
                        );
                        b.add_method(
                            sel!(observeValueForKeyPath:ofObject:change:context:),
                            observe as extern "C-unwind" fn(_, _, _, _, _, _),
                        );
                        b.add_method(
                            sel!(userContentController:didReceiveScriptMessage:),
                            script_message as extern "C-unwind" fn(_, _, _, _),
                        );
                        b.add_method(
                            sel!(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:),
                            deny_redirect as extern "C-unwind" fn(_, _, _, _, _, _, _),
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

extern "C-unwind" fn perform_key_equivalent(this: &AnyObject, _: Sel, event: *mut AnyObject) -> Bool {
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

extern "C-unwind" fn key_down(this: &AnyObject, _: Sel, event: *mut AnyObject) {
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

/// Lo que el sistema dice que hace una tecla (`moveLeft:`, `insertNewline:`…). Las que no tienen
/// nada asignado, como ⌘C, llegan como `noop:`: WebKit se lo pasa a la siguiente vista para saber
/// si alguien lo atiende, y la de winit acepta cualquier comando sin hacer nada. WebKit daba la
/// tecla por atendida y no la devolvía, así que el menú (Copiar, Pegar…) nunca la veía.
extern "C-unwind" fn do_command(this: &AnyObject, _: Sel, command: Sel) {
    if command == sel!(noop:) {
        return;
    }
    // SAFETY: como `perform_key_equivalent`.
    unsafe {
        if let Some(sup) = wk() {
            let _: () = msg_send![super(this, sup), doCommandBySelector: command];
        }
    }
}

/// Los modificadores también para midterm: si no, creería que ⌘ sigue pulsada tras soltarla con
/// la página enfocada (y un clic en el terminal abriría enlaces).
extern "C-unwind" fn flags_changed(this: &AnyObject, _: Sel, event: *mut AnyObject) {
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
extern "C-unwind" fn mouse_moved(this: &AnyObject, _: Sel, event: *mut AnyObject) {
    // SAFETY: como `perform_key_equivalent`.
    unsafe {
        // Con el ratón sobre lo que la tapa, la página no se entera (ni pone su cursor).
        let in_hole = event.as_ref().is_some_and(|e| {
            let sup: *mut AnyObject = msg_send![this, superview];
            sup.as_ref().is_some_and(|sup| {
                let p: NSPoint = msg_send![e, locationInWindow];
                let none: *mut AnyObject = std::ptr::null_mut();
                let p: NSPoint = msg_send![sup, convertPoint: p, fromView: none];
                in_hole(this, p)
            })
        });
        if let Some(sup) = wk().filter(|_| !in_hole) {
            let _: () = msg_send![super(this, sup), mouseMoved: event];
        }
        if !event.is_null() && has_focus(this) {
            if let Some(h) = host(this) {
                let _: () = msg_send![h, mouseMoved: event];
            }
        }
    }
}

/// `p` (en puntos de la vista que la contiene) cae en algo que tapa la vista `this`.
fn in_hole(this: &AnyObject, p: NSPoint) -> bool {
    let id = this as *const AnyObject as usize;
    HOLES.with(|h| {
        h.borrow().get(&id).is_some_and(|v| {
            v.iter().any(|r| {
                p.x >= r.origin.x
                    && p.x < r.origin.x + r.size.width
                    && p.y >= r.origin.y
                    && p.y < r.origin.y + r.size.height
            })
        })
    })
}

/// Lo que la tapa no es suyo: el clic (y la rueda) siguen a la vista de debajo, la de winit.
extern "C-unwind" fn hit_test(this: &AnyObject, _: Sel, p: NSPoint) -> *mut AnyObject {
    if in_hole(this, p) {
        return std::ptr::null_mut();
    }
    // SAFETY: como `perform_key_equivalent`; `hitTest:` recibe el punto en la vista que la contiene.
    unsafe {
        let Some(sup) = wk() else { return std::ptr::null_mut() };
        msg_send![super(this, sup), hitTest: p]
    }
}

/// El botón del ratón que se está atendiendo se ha pulsado sobre la vista (y no sobre lo que la
/// tapa).
///
/// # Safety
/// Como `has_focus`.
unsafe fn pressed_on(view: &AnyObject) -> bool {
    // SAFETY: propiedades de NSApplication, NSEvent y NSView; `locationInWindow` vale para los
    // eventos de ratón.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = app.as_ref().map_or(std::ptr::null_mut(), |a| msg_send![a, currentEvent]);
        let Some(event) = event.as_ref() else { return false };
        // NSEventTypeLeftMouseDown, RightMouseDown y OtherMouseDown.
        let kind: usize = msg_send![event, type];
        if !matches!(kind, 1 | 3 | 25) {
            return false;
        }
        let (at, mine): (*mut AnyObject, *mut AnyObject) = (msg_send![event, window], msg_send![view, window]);
        let Some(sup) = host(view).filter(|_| !at.is_null() && at == mine) else { return false };
        let none: *mut AnyObject = std::ptr::null_mut();
        let p: NSPoint = msg_send![event, locationInWindow];
        let p: NSPoint = msg_send![sup, convertPoint: p, fromView: none];
        let hit: *mut AnyObject = msg_send![view, hitTest: p];
        !hit.is_null()
    }
}

/// La página solo se queda con el teclado si se lo da midterm (`View::focus`) o con un clic en
/// ella. WebKit también lo pide cuando un script llama a `focus()` o hay un `autofocus`, y lo que
/// se estuviera escribiendo en el terminal acabaría en la página. `View::new` ya le dice que no lo
/// haga; esto cubre las versiones de WebKit sin esa API y cualquier otro camino.
extern "C-unwind" fn become_first_responder(this: &AnyObject, _: Sel) -> Bool {
    let id = this as *const AnyObject as usize;
    // SAFETY: como `perform_key_equivalent`.
    let ok: Bool = unsafe {
        if FOCUSING.get() != id && !pressed_on(this) {
            // Si una vista lo rechaza, AppKit se lo deja a la ventana, y las teclas se perderían:
            // se devuelve en cuanto acabe de repartirlo.
            let (now, none): (f64, *mut AnyObject) = (0.0, std::ptr::null_mut());
            let _: () = msg_send![this, performSelector: sel!(midtermReturnFocus), withObject: none, afterDelay: now];
            return Bool::NO;
        }
        let Some(sup) = wk() else { return Bool::NO };
        msg_send![super(this, sup), becomeFirstResponder]
    };
    if ok.as_bool() {
        emit(this, Event::Focused);
    }
    ok
}

/// Tras rechazar el foco (`become_first_responder`): si se lo ha quedado la ventana, se lo da a la
/// vista de winit.
extern "C-unwind" fn return_focus(this: &AnyObject, _: Sel) {
    // SAFETY: como `perform_key_equivalent`.
    unsafe {
        let window: *mut AnyObject = msg_send![this, window];
        let Some(w) = window.as_ref() else { return };
        let fr: *mut AnyObject = msg_send![w, firstResponder];
        if std::ptr::eq(fr, w) {
            if let Some(h) = host(this) {
                let _: bool = msg_send![w, makeFirstResponder: h];
            }
        }
    }
}

// ───────────────────────── MidtermWebDelegate ─────────────────────────

extern "C-unwind" fn nav_started(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    emit(view, Event::Started);
}

extern "C-unwind" fn nav_committed(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    // SAFETY: WebKit pasa la vista viva, en el hilo principal.
    let url = unsafe {
        view.as_ref().and_then(|v| {
            let u: *mut AnyObject = msg_send![v, URL];
            url_string(u.as_ref()?)
        })
    };
    if is_blank_url(url.as_deref()) {
        // SAFETY: WebKit pasa la vista viva, en el hilo principal.
        unsafe {
            if let Some(v) = view.as_ref() {
                hide_background(v);
            }
        }
    }
    emit(view, Event::Committed(url));
}

extern "C-unwind" fn nav_finished(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    // SAFETY: WebKit pasa la vista viva, en el hilo principal.
    unsafe {
        if let Some(v) = view.as_ref() {
            reveal_background(v);
        }
    }
    emit(view, Event::Changed);
}

extern "C-unwind" fn nav_failed(
    _this: &AnyObject,
    _: Sel,
    view: *mut AnyObject,
    _nav: *mut AnyObject,
    error: *mut AnyObject,
) {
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

/// Con `CRASH_MAX` cierres en `CRASH_SPAN`, la página no se vuelve a cargar sola.
const CRASH_SPAN: Duration = Duration::from_secs(60);
const CRASH_MAX: usize = 3;

/// Apunta un cierre del proceso de la página y dice si se recarga.
fn may_reload(crashes: &mut VecDeque<Instant>, now: Instant) -> bool {
    while crashes.front().is_some_and(|t| now.saturating_duration_since(*t) >= CRASH_SPAN) {
        crashes.pop_front();
    }
    crashes.push_back(now);
    crashes.len() < CRASH_MAX
}

/// El proceso de la página ha muerto (memoria, un fallo): se recarga, como hace Safari. Si le pasa
/// una y otra vez, se deja de intentar: recargarla sin parar ocuparía la CPU y volvería a fallar.
extern "C-unwind" fn content_terminated(_this: &AnyObject, _: Sel, view: *mut AnyObject) {
    let again = NAV.with(|nav| {
        let mut nav = nav.borrow_mut();
        may_reload(&mut nav.entry(view as usize).or_default().crashes, Instant::now())
    });
    // SAFETY: WebKit pasa la vista viva, en el hilo principal.
    unsafe {
        if let Some(v) = view.as_ref() {
            hide_background(v);
            if again {
                let _: *mut AnyObject = msg_send![v, reload];
            }
        }
    }
    emit(view, if again { Event::Changed } else { Event::Crashed });
}

/// Una carga pedida desde midterm empieza la cuenta de cierres de nuevo.
fn forget_crashes(id: usize) {
    NAV.with(|nav| {
        if let Some(st) = nav.borrow_mut().get_mut(&id) {
            st.crashes.clear();
        }
    });
}

/// `target="_blank"` y `window.open`: no se abre otra vista, se avisa con la dirección.
extern "C-unwind" fn create_web_view(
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

extern "C-unwind" fn observe(
    _this: &AnyObject,
    _: Sel,
    _key: *mut AnyObject,
    object: *mut AnyObject,
    _change: *mut AnyObject,
    _context: *mut c_void,
) {
    emit(object, Event::Changed);
}

/// Un mensaje de la página para el manejador de la consola o del selector aislado.
/// Solo se aceptan mensajes del marco principal (los iframes cross-origin no pueden envenenar
/// la consola ni falsificar eventos).
extern "C-unwind" fn script_message(_this: &AnyObject, _: Sel, _ucc: *mut AnyObject, message: *mut AnyObject) {
    // SAFETY: WebKit pasa un WKScriptMessage vivo, en el hilo principal.
    unsafe {
        let Some(m) = message.as_ref() else { return };
        let frame_info: *mut AnyObject = msg_send![m, frameInfo];
        let is_main = frame_info.as_ref().is_some_and(|fi| {
            let main: bool = msg_send![fi, isMainFrame];
            main
        });
        if !is_main {
            return;
        }
        let view: *mut AnyObject = msg_send![m, webView];
        let name: *mut NSString = msg_send![m, name];
        let is_picker = name.as_ref().is_some_and(|n| n.to_string() == PICKER_HANDLER);
        let body: *mut AnyObject = msg_send![m, body];
        // El texto lo pone la página, que puede llamar por su cuenta a la consola.
        if let Some(Ok(body)) = body.as_ref().filter(|b| b.downcast_ref::<NSString>().is_some()).map(|b| script_text(b))
        {
            emit(view, if is_picker { Event::Picker(body) } else { Event::Console(body) });
        }
    }
}

/// Impide que `local_session` siga redirecciones 3xx hacia orígenes externos o filtre cabeceras
/// (`Cookie`, `Authorization`): devuelve `nil` para que la respuesta 3xx vuelva a `fetch_and_load_clean`
/// y se delegue de vuelta a `WKWebView` de forma nativa.
extern "C-unwind" fn deny_redirect(
    _this: &AnyObject,
    _: Sel,
    _session: *mut AnyObject,
    _task: *mut AnyObject,
    _response: *mut AnyObject,
    _new_request: *mut AnyObject,
    completion: &DynBlock<dyn Fn(*mut AnyObject)>,
) {
    completion.call((std::ptr::null_mut(),));
}

// ───────────────────────── Desarrollo local (CSP y TLS) ─────────────────────────

/// Esquemas permitidos en navegaciones dentro de `WKWebView`. Bloquea `file:`, `smb:`, `vscode:`, etc.
fn allowed_nav_scheme(scheme: &str) -> bool {
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "about" | "blob" | "data")
}

/// Política de navegación: rechaza esquemas no web, guarda la petición principal y, si el origen
/// local ya está en `UIR_ORIGINS`, intercepta la petición aquí mismo para hacer una sola
/// descarga al servidor local en vez de dos.
extern "C-unwind" fn decide_nav_action(
    _this: &AnyObject,
    _: Sel,
    view: *mut AnyObject,
    action: *mut AnyObject,
    handler: &DynBlock<dyn Fn(isize)>,
) {
    // SAFETY: WebKit pasa objetos vivos en el hilo principal.
    let allowed = unsafe {
        action.as_ref().is_none_or(|a| {
            let req: *mut AnyObject = msg_send![a, request];
            let url: *mut AnyObject = req.as_ref().map_or(std::ptr::null_mut(), |r| msg_send![r, URL]);
            let scheme: *mut NSString = url.as_ref().map_or(std::ptr::null_mut(), |u| msg_send![u, scheme]);
            scheme.as_ref().is_none_or(|s| allowed_nav_scheme(&s.to_string()))
        })
    };
    if !allowed {
        // WKNavigationActionPolicyCancel = 0.
        handler.call((0,));
        return;
    }
    // SAFETY: WebKit pasa objetos vivos en el hilo principal.
    let preempt: Option<Retained<AnyObject>> = unsafe {
        match (view.as_ref(), action.as_ref()) {
            (Some(v), Some(a)) => handle_nav_action(v, a),
            _ => None,
        }
    };
    if let Some(url) = preempt {
        // WKNavigationActionPolicyCancel = 0: evitamos que WebKit haga la primera petición.
        handler.call((0,));
        // SAFETY: `view` es vivo en el hilo principal y `url` está retenido.
        unsafe {
            if let Some(v) = view.as_ref() {
                rewrite_local_page(v, &url, true);
            }
        }
    } else {
        // WKNavigationActionPolicyAllow = 1.
        handler.call((1,));
    }
}

/// Lo que se sabe de una navegación principal para saber de dónde viene.
struct Hop<'a> {
    /// La ha pedido midterm (la barra de direcciones, un agente) o es una recarga.
    ours: bool,
    /// Redirección del servidor: si ya venía de otro sitio y el host que redirige.
    redirect: Option<(bool, Option<&'a str>)>,
    /// El host de quien la pide: sin él, su origen es opaco (un iframe `sandbox` o `data:`).
    source: Option<&'a str>,
    target: Option<&'a str>,
}

/// La navegación viene de otro sitio: sin las cookies `SameSite=Strict` del de destino.
fn comes_from_elsewhere(hop: &Hop) -> bool {
    let Some(target) = hop.target else { return false };
    let other = |host: Option<&str>| host.is_none_or(|h| !h.eq_ignore_ascii_case(target));
    match hop.redirect {
        Some((already, from)) => already || other(from),
        None => !hop.ours && other(hop.source),
    }
}

/// El host de una petición.
///
/// # Safety
/// `req` es un NSURLRequest vivo.
unsafe fn request_host(req: &AnyObject) -> Option<String> {
    // SAFETY: métodos de NSURLRequest y NSURL.
    unsafe {
        let url: *mut AnyObject = msg_send![req, URL];
        let host: *mut NSString = url.as_ref().map_or(std::ptr::null_mut(), |u| msg_send![u, host]);
        host.as_ref().map(|h| h.to_string().to_ascii_lowercase())
    }
}

/// Registra la última petición principal y decide si conviene anticiparse (petición única)
/// porque el origen local ya está en `UIR_ORIGINS`.
///
/// # Safety
/// `view` y `action` son objetos vivos de WebKit en el hilo principal.
unsafe fn handle_nav_action(view: &AnyObject, action: &AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: métodos de WKNavigationAction, WKFrameInfo y NSURLRequest en el hilo principal.
    unsafe {
        let frame: *mut AnyObject = msg_send![action, targetFrame];
        let is_main = frame.as_ref().is_some_and(|f| {
            let m: bool = msg_send![f, isMainFrame];
            m
        });
        if !is_main {
            return None;
        }
        let req: *mut AnyObject = msg_send![action, request];
        let retained = Retained::retain(req);
        let redirect = responds(action, sel!(_isRedirect)) && msg_send![action, _isRedirect];
        let source_host = {
            let src: *mut AnyObject = msg_send![action, sourceFrame];
            src.as_ref().and_then(|sf| {
                let sec: *mut AnyObject = msg_send![sf, securityOrigin];
                let h: *mut NSString = sec.as_ref().map_or(std::ptr::null_mut(), |o| msg_send![o, host]);
                h.as_ref().map(|s| s.to_string()).filter(|s| !s.is_empty())
            })
        };
        let target = req.as_ref().and_then(|r| {
            let u: *mut AnyObject = msg_send![r, URL];
            u.as_ref().and_then(|u| url_string(u))
        });
        // WKNavigationTypeBackForward = 2: dejar el historial / bfcache nativo.
        let nav_type: isize = msg_send![action, navigationType];
        let id = view as *const AnyObject as usize;
        cancel_rewrite(id);
        let bypass = NAV.with(|nav| {
            let mut map = nav.borrow_mut();
            let st = map.entry(id).or_default();
            let bypass = st.bypass_once.take();
            let target_host = req.as_ref().and_then(|r| request_host(r));
            let asked = target_host.is_some() && st.asked_host == target_host;
            if asked {
                st.asked_host = None;
            }
            // La misma navegación, que se le devuelve a WebKit: viene de donde viniera.
            let same = bypass.is_some() && bypass == target;
            if !same {
                let previous = st.last_request.as_ref().and_then(|r| request_host(r));
                st.last_cross_site = comes_from_elsewhere(&Hop {
                    // WKNavigationTypeReload = 3.
                    ours: asked || nav_type == 3,
                    redirect: redirect.then_some((st.last_cross_site, previous.as_deref())),
                    source: source_host.as_deref(),
                    target: target_host.as_deref(),
                });
            }
            st.last_request = retained;
            bypass
        });
        if !responds(view, sel!(loadSimulatedRequest:response:responseData:)) {
            return None;
        }
        if nav_type == 2 {
            return None;
        }
        let req_ref = req.as_ref()?;
        if !is_idempotent_request(req_ref) {
            return None;
        }
        let url: *mut AnyObject = msg_send![req_ref, URL];
        let url_ref = url.as_ref()?;
        let origin = local_http_origin(url_ref)?;
        if !UIR_ORIGINS.with(|s| s.borrow().contains(&origin)) {
            return None;
        }
        let target_str = url_string(url_ref)?;
        if bypass.as_deref() == Some(target_str.as_str()) {
            return None;
        }
        // WKNavigationTypeReload = 3 no es un salto de ancla aunque la URL tenga `#`.
        if nav_type != 3 {
            let cur: *mut AnyObject = msg_send![view, URL];
            if let Some(cur_str) = cur.as_ref().and_then(|u| url_string(u)) {
                if is_same_document_fragment(&cur_str, &target_str) {
                    return None;
                }
            }
        }
        Retained::retain(url)
    }
}

/// WebKit aplica la directiva CSP `upgrade-insecure-requests` también a `http://localhost`
/// (a diferencia de Chrome y Firefox, WebKit bug 250776), haciendo que los scripts y recursos
/// locales pasen a `https://` y fallen. Si una respuesta `http://` de desarrollo local trae
/// esa directiva, cancelamos la respuesta, apuntamos su origen en `UIR_ORIGINS` (para que las
/// siguientes cargas solo hagan una petición), descargamos limpio y cargamos con
/// `loadSimulatedRequest`.
extern "C-unwind" fn decide_nav_response(
    _this: &AnyObject,
    _: Sel,
    view: *mut AnyObject,
    nav_response: *mut AnyObject,
    handler: &DynBlock<dyn Fn(isize)>,
) {
    // SAFETY: WebKit pasa objetos vivos en el hilo principal.
    let rewrite = unsafe {
        match (view.as_ref(), nav_response.as_ref()) {
            (Some(v), Some(nr)) => should_rewrite_local_response(v, nr),
            _ => None,
        }
    };
    if let Some((url, origin)) = rewrite {
        UIR_ORIGINS.with(|s| {
            s.borrow_mut().insert(origin);
        });
        // WKNavigationResponsePolicyCancel = 0.
        handler.call((0,));
        // SAFETY: `view` es vivo en el hilo principal y `url` está retenido.
        unsafe {
            if let Some(v) = view.as_ref() {
                rewrite_local_page(v, &url, false);
            }
        }
    } else {
        // WKNavigationResponsePolicyAllow = 1.
        handler.call((1,));
    }
}

/// Tipo opaco para `SecTrustRef` (`^{__SecTrust=}` en las firmas de Objective-C).
#[repr(C)]
struct SecTrust {
    _private: [u8; 0],
}

// SAFETY: coincide con la codificación de Objective-C de `SecTrustRef` (`^{__SecTrust=}`).
unsafe impl objc2::encode::RefEncode for SecTrust {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("__SecTrust", &[]));
}

/// Tipo opaco para `CGPathRef` (`^{CGPath=}` en las firmas de Objective-C).
#[repr(C)]
struct CGPath {
    _private: [u8; 0],
}

// SAFETY: coincide con la codificación de Objective-C de `CGPathRef` (`^{CGPath=}`).
unsafe impl objc2::encode::RefEncode for CGPath {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("CGPath", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPathCreateWithRect(rect: NSRect, transform: *const c_void) -> *const CGPath;
    fn CGPathCreateWithRoundedRect(rect: NSRect, cw: f64, ch: f64, transform: *const c_void) -> *const CGPath;
    /// macOS 13+.
    fn CGPathCreateCopyBySubtractingPath(path: *const CGPath, mask: *const CGPath, even_odd: bool) -> *const CGPath;
    fn CGPathRelease(path: *const CGPath);
}

/// La caja `size` (desde 0,0) sin las de `holes` (con sus esquinas redondeadas). `None` si
/// CoreGraphics falla. Hay que soltarlo con `CGPathRelease`.
fn path_without(size: NSSize, holes: &[(NSRect, f64)]) -> Option<*const CGPath> {
    // SAFETY: funciones de CoreGraphics con caminos que se crean aquí y se sueltan al dejar de
    // usarlos; el radio no pasa de la mitad del lado (si no, `CGPathCreateWithRoundedRect` aborta).
    unsafe {
        let mut path = CGPathCreateWithRect(NSRect::new(NSPoint::new(0.0, 0.0), size), std::ptr::null());
        for (r, radius) in holes {
            if path.is_null() {
                return None;
            }
            let radius = radius.clamp(0.0, (r.size.width.min(r.size.height) / 2.0).max(0.0));
            let hole = CGPathCreateWithRoundedRect(*r, radius, radius, std::ptr::null());
            if hole.is_null() {
                continue;
            }
            let cut = CGPathCreateCopyBySubtractingPath(path, hole, false);
            CGPathRelease(hole);
            CGPathRelease(path);
            path = cut;
        }
        (!path.is_null()).then_some(path)
    }
}

/// En desarrollo local (`https://localhost`, `127.0.0.1`, `[::1]`) acepta certificados
/// autofirmados; para el resto de dominios deja la verificación estándar de WebKit.
extern "C-unwind" fn auth_challenge(
    _this: &AnyObject,
    _: Sel,
    _view: *mut AnyObject,
    challenge: *mut AnyObject,
    handler: &DynBlock<dyn Fn(isize, *mut AnyObject)>,
) {
    // SAFETY: WebKit pasa un NSURLAuthenticationChallenge vivo en el hilo principal.
    let cred: Option<*mut AnyObject> = unsafe {
        challenge.as_ref().and_then(|c| {
            let space: *mut AnyObject = msg_send![c, protectionSpace];
            let space = space.as_ref()?;
            let method: *mut NSString = msg_send![space, authenticationMethod];
            let method = method.as_ref()?.to_string();
            if method != "NSURLAuthenticationMethodServerTrust" {
                return None;
            }
            let host: *mut NSString = msg_send![space, host];
            let host = host.as_ref()?.to_string();
            if !is_loopback_host(&host) {
                return None;
            }
            let trust: *mut SecTrust = msg_send![space, serverTrust];
            if trust.is_null() {
                return None;
            }
            let cred: *mut AnyObject = msg_send![class!(NSURLCredential), credentialForTrust: trust];
            (!cred.is_null()).then_some(cred)
        })
    };
    if let Some(cred) = cred {
        // NSURLSessionAuthChallengeUseCredential = 0.
        handler.call((0, cred));
    } else {
        // NSURLSessionAuthChallengePerformDefaultHandling = 1.
        handler.call((1, std::ptr::null_mut()));
    }
}

/// Comprueba si la respuesta es una página `http://` local con `upgrade-insecure-requests`
/// en la cabecera `Content-Security-Policy` y podemos recargarla limpia sin efectos secundarios.
/// En el camino normal (sin CSP) hace una única consulta O(1) con `valueForHTTPHeaderField:`.
///
/// # Safety
/// `view` y `nav_response` son objetos vivos de WebKit en el hilo principal.
unsafe fn should_rewrite_local_response(
    view: &AnyObject,
    nav_response: &AnyObject,
) -> Option<(Retained<AnyObject>, (String, u16))> {
    // SAFETY: métodos de WKWebView, WKNavigationResponse y NSHTTPURLResponse.
    unsafe {
        if !responds(view, sel!(loadSimulatedRequest:response:responseData:)) {
            return None;
        }
        let is_main: bool = msg_send![nav_response, isForMainFrame];
        let can_show: bool = msg_send![nav_response, canShowMIMEType];
        if !is_main || !can_show {
            return None;
        }
        let resp: *mut AnyObject = msg_send![nav_response, response];
        let resp = resp.as_ref()?;
        let is_http: bool = msg_send![resp, isKindOfClass: class!(NSHTTPURLResponse)];
        if !is_http {
            return None;
        }
        let url: *mut AnyObject = msg_send![resp, URL];
        let url_ref = url.as_ref()?;
        let origin = local_http_origin(url_ref)?;
        // Consulta rápida O(1) antes de mirar el resto de cabeceras.
        let csp = http_header_value(resp, "Content-Security-Policy")?;
        if !csp_has_upgrade_insecure_requests(&csp) {
            return None;
        }
        if http_header_value(resp, "Content-Disposition")
            .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("attachment"))
        {
            return None;
        }
        // Solo repetimos peticiones idempotentes (GET/HEAD) para no reenviar un POST.
        let id = view as *const AnyObject as usize;
        let is_idempotent = NAV.with(|nav| {
            let map = nav.borrow();
            map.get(&id).and_then(|s| s.last_request.as_ref()).is_none_or(|req| is_idempotent_request(req))
        });
        if !is_idempotent {
            return None;
        }
        Some((Retained::retain(url)?, origin))
    }
}

/// Descarga `url` con las cookies de `view`, elimina `upgrade-insecure-requests` de la cabecera
/// `Content-Security-Policy` y de cualquier `<meta>` CSP del HTML, y carga el resultado con
/// `loadSimulatedRequest:response:responseData:` (manteniendo origen, URL, cookies e historial).
/// Si `from_action` es true, venimos de `decidePolicyForNavigationAction:` (petición única).
///
/// # Safety
/// `view` y `url` son objetos vivos en el hilo principal.
unsafe fn rewrite_local_page(view: &AnyObject, url: &AnyObject, from_action: bool) {
    let Some(session) = local_session() else { return };
    // SAFETY: objetos vivos en el hilo principal.
    let Some(view_ret) = (unsafe { Retained::retain(view as *const AnyObject as *mut AnyObject) }) else { return };
    let Some(url_ret) = (unsafe { Retained::retain(url as *const AnyObject as *mut AnyObject) }) else { return };
    let id = view as *const AnyObject as usize;

    let (gen, saved_headers, cross_site) = NAV.with(|nav| {
        let mut map = nav.borrow_mut();
        let st = map.entry(id).or_default();
        if let Some(old) = st.task.take() {
            // SAFETY: tarea NSURLSessionDataTask viva.
            unsafe {
                let _: () = msg_send![&*old, cancel];
            }
        }
        st.gen = st.gen.wrapping_add(1);
        st.rewriting = true;
        // SAFETY: petición guardada viva en el hilo principal.
        let hdrs = unsafe {
            st.last_request.as_ref().map(|req| {
                let d: *mut AnyObject = msg_send![&**req, allHTTPHeaderFields];
                d.as_ref().map(|d| dict_entries(d)).unwrap_or_default()
            })
        }
        .unwrap_or_default();
        (st.gen, hdrs, st.last_cross_site)
    });
    emit(view, Event::Changed);

    // SAFETY: `configuration.websiteDataStore.httpCookieStore.getAllCookies:` en el hilo principal.
    unsafe {
        let cfg: *mut AnyObject = msg_send![&*view_ret, configuration];
        let ds: *mut AnyObject = cfg.as_ref().map_or(std::ptr::null_mut(), |c| msg_send![c, websiteDataStore]);
        let store: *mut AnyObject = ds.as_ref().map_or(std::ptr::null_mut(), |d| msg_send![d, httpCookieStore]);
        let Some(store) = store.as_ref() else {
            fetch_and_load_clean(view_ret, url_ret, session, gen, saved_headers, None, from_action);
            return;
        };
        let state = Cell::new(Some((view_ret, url_ret, session, saved_headers)));
        let block = RcBlock::new(move |cookies: *mut AnyObject| {
            let Some((view_ret, url_ret, session, saved_headers)) = state.take() else { return };
            if !gen_is_current(id, gen) {
                return;
            }
            let cookie_header = cookies.as_ref().and_then(|arr| matching_cookie_header(arr, &url_ret, cross_site));
            fetch_and_load_clean(view_ret, url_ret, session, gen, saved_headers, cookie_header, from_action);
        });
        let _: () = msg_send![store, getAllCookies: &*block];
    }
}

/// Ejecuta la petición limpia con `NSURLSession` y, al volver en el hilo principal, llama a
/// `loadSimulatedRequest:response:responseData:`.
///
/// # Safety
/// Objetos vivos en el hilo principal.
unsafe fn fetch_and_load_clean(
    view: Retained<AnyObject>,
    url: Retained<AnyObject>,
    session: Retained<AnyObject>,
    gen: u64,
    saved_headers: Vec<(String, String)>,
    cookie_header: Option<String>,
    from_action: bool,
) {
    let id = &*view as *const AnyObject as usize;
    // SAFETY: construcción de NSMutableURLRequest y NSURLSessionDataTask en el hilo principal.
    unsafe {
        // NSURLRequestReloadIgnoringLocalCacheData = 1.
        let req: Option<Retained<AnyObject>> = msg_send![
            class!(NSMutableURLRequest),
            requestWithURL: &*url,
            cachePolicy: 1usize,
            timeoutInterval: 30.0f64
        ];
        let Some(req) = req else {
            finish_rewrite(id, gen);
            return;
        };
        let mut has_accept = false;
        for (k, v) in saved_headers {
            if k.eq_ignore_ascii_case("cookie")
                || k.eq_ignore_ascii_case("host")
                || k.eq_ignore_ascii_case("content-length")
                || k.eq_ignore_ascii_case("accept-encoding")
            {
                continue;
            }
            if k.eq_ignore_ascii_case("accept") {
                has_accept = true;
            }
            let ks = NSString::from_str(&k);
            let vs = NSString::from_str(&v);
            let _: () = msg_send![&*req, setValue: &*vs, forHTTPHeaderField: &*ks];
        }
        if !has_accept {
            let ks = NSString::from_str("Accept");
            let vs = NSString::from_str("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8");
            let _: () = msg_send![&*req, setValue: &*vs, forHTTPHeaderField: &*ks];
        }
        if let Some(cookie) = cookie_header {
            let ks = NSString::from_str("Cookie");
            let vs = NSString::from_str(&cookie);
            let _: () = msg_send![&*req, setValue: &*vs, forHTTPHeaderField: &*ks];
        }

        let state = Cell::new(Some((view, url)));
        let block = RcBlock::new(move |data: *mut AnyObject, resp: *mut AnyObject, err: *mut AnyObject| {
            let Some((view, orig_url)) = state.take() else { return };
            if !gen_is_current(id, gen) {
                return;
            }
            NAV.with(|nav| {
                if let Some(st) = nav.borrow_mut().get_mut(&id) {
                    st.task = None;
                }
            });
            if let Some(e) = err.as_ref() {
                finish_rewrite(id, gen);
                let code: isize = msg_send![e, code];
                let desc: *mut NSString = msg_send![e, localizedDescription];
                let text = desc.as_ref().map_or_else(|| format!("Error {code}"), |d| d.to_string());
                emit(&*view, Event::Failed { code, text });
                return;
            }
            let Some(resp_ref) = resp.as_ref() else {
                finish_rewrite(id, gen);
                return;
            };
            let is_http: bool = msg_send![resp_ref, isKindOfClass: class!(NSHTTPURLResponse)];
            if !is_http {
                finish_rewrite(id, gen);
                return;
            }
            let final_url: *mut AnyObject = msg_send![resp_ref, URL];
            let final_url_ref = final_url.as_ref().unwrap_or(&*orig_url);
            let status: isize = msg_send![resp_ref, statusCode];

            // Si el servidor devolvió una redirección 3xx o la URL final ya no es un origen local
            // HTTP, devolvemos la navegación a WebKit sin alterar cabeceras CSP ni seguirla aquí.
            if (300..400).contains(&status) || local_http_origin(final_url_ref).is_none() {
                if let Some(url_str) = url_string(&orig_url) {
                    NAV.with(|nav| {
                        if let Some(st) = nav.borrow_mut().get_mut(&id) {
                            st.bypass_once = Some(url_str);
                        }
                    });
                }
                finish_rewrite(id, gen);
                let r: *mut AnyObject = msg_send![class!(NSURLRequest), requestWithURL: &*orig_url];
                if let Some(r) = r.as_ref() {
                    let _: *mut AnyObject = msg_send![&*view, loadRequest: r];
                }
                return;
            }

            // Si anticipamos una descarga (`Content-Disposition: attachment`), se la devolvemos a WebKit.
            if from_action
                && http_header_value(resp_ref, "Content-Disposition")
                    .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("attachment"))
            {
                if let Some(url_str) = url_string(final_url_ref) {
                    NAV.with(|nav| {
                        if let Some(st) = nav.borrow_mut().get_mut(&id) {
                            st.bypass_once = Some(url_str);
                        }
                    });
                }
                finish_rewrite(id, gen);
                let r: *mut AnyObject = msg_send![class!(NSURLRequest), requestWithURL: final_url_ref];
                if let Some(r) = r.as_ref() {
                    let _: *mut AnyObject = msg_send![&*view, loadRequest: r];
                }
                return;
            }

            let raw_headers: *mut AnyObject = msg_send![resp_ref, allHeaderFields];
            let entries = raw_headers.as_ref().map(|d| dict_entries(d)).unwrap_or_default();

            let mut is_html = false;
            let mut has_ct = false;
            let mut had_uir = false;
            let clean_dict: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), new];
            for (k, v) in entries {
                if k.eq_ignore_ascii_case("content-encoding")
                    || k.eq_ignore_ascii_case("transfer-encoding")
                    || k.eq_ignore_ascii_case("content-length")
                {
                    continue;
                }
                if k.eq_ignore_ascii_case("content-type") {
                    has_ct = true;
                    let low = v.to_ascii_lowercase();
                    if low.contains("text/html") || low.contains("application/xhtml+xml") {
                        is_html = true;
                    }
                }
                if k.eq_ignore_ascii_case("content-security-policy") {
                    if csp_has_upgrade_insecure_requests(&v) {
                        had_uir = true;
                    }
                    if let Some(clean) = strip_upgrade_insecure_requests(&v) {
                        let ks = NSString::from_str(&k);
                        let vs = NSString::from_str(&clean);
                        let _: () = msg_send![&*clean_dict, setObject: &*vs, forKey: &*ks];
                    }
                    continue;
                }
                let ks = NSString::from_str(&k);
                let vs = NSString::from_str(&v);
                let _: () = msg_send![&*clean_dict, setObject: &*vs, forKey: &*ks];
            }

            let mut body_data: Option<Retained<AnyObject>> = data.as_ref().and_then(|_| Retained::retain(data));
            if is_html || !has_ct {
                if let Some(d) = body_data.as_ref() {
                    let len: usize = msg_send![&**d, length];
                    let ptr: *const c_void = msg_send![&**d, bytes];
                    if !ptr.is_null() && len > 0 && len <= 2 * 1024 * 1024 {
                        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len);
                        if let Ok(html) = std::str::from_utf8(bytes) {
                            if let Some(cleaned) = strip_meta_upgrade_insecure_requests(html) {
                                had_uir = true;
                                let b = cleaned.as_bytes();
                                let nd: Option<Retained<AnyObject>> = msg_send![
                                    class!(NSData),
                                    dataWithBytes: b.as_ptr().cast::<c_void>(),
                                    length: b.len()
                                ];
                                if nd.is_some() {
                                    body_data = nd;
                                }
                            }
                        }
                    }
                }
            }
            // Si el servidor dejó de enviar `upgrade-insecure-requests`, olvidamos el origen para
            // volver a cargar de forma nativa en las siguientes navegaciones.
            if let Some(origin) = local_http_origin(&orig_url) {
                UIR_ORIGINS.with(|s| {
                    let mut set = s.borrow_mut();
                    if had_uir {
                        set.insert(origin);
                    } else if from_action {
                        set.remove(&origin);
                    }
                });
            }
            let body_data = match body_data {
                Some(d) => d,
                None => msg_send![class!(NSData), data],
            };
            let body_len: usize = msg_send![&*body_data, length];
            let cl_k = NSString::from_str("Content-Length");
            let cl_v = NSString::from_str(&body_len.to_string());
            let _: () = msg_send![&*clean_dict, setObject: &*cl_v, forKey: &*cl_k];

            let ver = NSString::from_str("HTTP/1.1");
            let alloc: Allocated<AnyObject> = msg_send![class!(NSHTTPURLResponse), alloc];
            let clean_resp: Option<Retained<AnyObject>> = msg_send![
                alloc,
                initWithURL: final_url_ref,
                statusCode: status,
                HTTPVersion: &*ver,
                headerFields: &*clean_dict
            ];
            let sim_req: Option<Retained<AnyObject>> = msg_send![class!(NSURLRequest), requestWithURL: final_url_ref];
            if let (Some(clean_resp), Some(sim_req)) = (clean_resp, sim_req) {
                // `loadSimulatedRequest` vuelve a pasar por `decidePolicyForNavigationAction:`:
                // marcar la URL evita interceptar la propia carga simulada.
                let bypass_url = url_string(final_url_ref);
                NAV.with(|nav| {
                    if let Some(st) = nav.borrow_mut().get_mut(&id) {
                        st.bypass_once = bypass_url;
                    }
                });
                let _: *mut AnyObject = msg_send![
                    &*view,
                    loadSimulatedRequest: &*sim_req,
                    response: &*clean_resp,
                    responseData: &*body_data
                ];
            }
            finish_rewrite(id, gen);
            emit(&*view, Event::Changed);
        });

        let task: Option<Retained<AnyObject>> =
            msg_send![&*session, dataTaskWithRequest: &*req, completionHandler: &*block];
        if let Some(task) = task {
            let _: () = msg_send![&*task, resume];
            NAV.with(|nav| {
                if let Some(st) = nav.borrow_mut().get_mut(&id) {
                    if st.gen == gen {
                        st.task = Some(task);
                    }
                }
            });
        } else {
            finish_rewrite(id, gen);
        }
    }
}

fn local_session() -> Option<Retained<AnyObject>> {
    LOCAL_SESSION.with(|cell| {
        cell.get_or_init(|| {
            // SAFETY: API pública de Foundation en el hilo principal.
            unsafe {
                let cfg: *mut AnyObject = msg_send![class!(NSURLSessionConfiguration), ephemeralSessionConfiguration];
                let cfg = cfg.as_ref()?;
                let _: () = msg_send![cfg, setHTTPShouldSetCookies: false];
                let none: *mut AnyObject = std::ptr::null_mut();
                let _: () = msg_send![cfg, setHTTPCookieStorage: none];
                let _: () = msg_send![cfg, setURLCache: none];
                let main_q: *mut AnyObject = msg_send![class!(NSOperationQueue), mainQueue];
                let del = delegate();
                let del_ptr: *const AnyObject = del.as_deref().map_or(std::ptr::null(), |d| d as *const AnyObject);
                let session: Option<Retained<AnyObject>> = msg_send![
                    class!(NSURLSession),
                    sessionWithConfiguration: cfg,
                    delegate: del_ptr,
                    delegateQueue: main_q
                ];
                session
            }
        })
        .clone()
    })
}

fn gen_is_current(id: usize, gen: u64) -> bool {
    NAV.with(|nav| nav.borrow().get(&id).is_some_and(|s| s.gen == gen))
}

fn finish_rewrite(id: usize, gen: u64) {
    NAV.with(|nav| {
        if let Some(st) = nav.borrow_mut().get_mut(&id) {
            if st.gen == gen {
                st.rewriting = false;
                st.task = None;
            }
        }
    });
}

fn cancel_rewrite(id: usize) {
    NAV.with(|nav| {
        if let Some(st) = nav.borrow_mut().get_mut(&id) {
            st.gen = st.gen.wrapping_add(1);
            st.rewriting = false;
            if let Some(task) = st.task.take() {
                // SAFETY: tarea NSURLSessionDataTask viva.
                unsafe {
                    let _: () = msg_send![&*task, cancel];
                }
            }
        }
    });
}

fn is_rewriting(id: usize) -> bool {
    NAV.with(|nav| nav.borrow().get(&id).is_some_and(|s| s.rewriting))
}

/// Devuelve `(host_en_minúsculas, puerto)` si `url` es `http://` hacia un host local de desarrollo.
///
/// # Safety
/// `url` es un NSURL vivo.
unsafe fn local_http_origin(url: &AnyObject) -> Option<(String, u16)> {
    // SAFETY: `scheme`, `host` y `port` de NSURL.
    unsafe {
        let scheme: *mut NSString = msg_send![url, scheme];
        if !scheme.as_ref()?.to_string().eq_ignore_ascii_case("http") {
            return None;
        }
        let host: *mut NSString = msg_send![url, host];
        let host = host.as_ref()?.to_string();
        if !is_local_dev_host(&host) {
            return None;
        }
        let port_num: *mut AnyObject = msg_send![url, port];
        let port: u16 = match port_num.as_ref() {
            Some(n) => msg_send![n, unsignedShortValue],
            None => 80,
        };
        Some((host.to_ascii_lowercase(), port))
    }
}

/// True si `req` es una petición GET o HEAD (idempotente).
///
/// # Safety
/// `req` es un NSURLRequest vivo.
unsafe fn is_idempotent_request(req: &AnyObject) -> bool {
    // SAFETY: `HTTPMethod` de NSURLRequest.
    unsafe {
        let m: *mut NSString = msg_send![req, HTTPMethod];
        m.as_ref().is_none_or(|s| {
            let s = s.to_string();
            s.eq_ignore_ascii_case("GET") || s.eq_ignore_ascii_case("HEAD")
        })
    }
}

/// Lee una cabecera HTTP sin distinción de mayúsculas en O(1) usando `valueForHTTPHeaderField:`.
///
/// # Safety
/// `resp` es un NSHTTPURLResponse vivo.
unsafe fn http_header_value(resp: &AnyObject, name: &str) -> Option<String> {
    // SAFETY: `valueForHTTPHeaderField:` (macOS 10.15+) o respaldo por `allHeaderFields`.
    unsafe {
        if responds(resp, sel!(valueForHTTPHeaderField:)) {
            let key = NSString::from_str(name);
            let val: *mut NSString = msg_send![resp, valueForHTTPHeaderField: &*key];
            return val.as_ref().map(|s| s.to_string());
        }
        let headers: *mut AnyObject = msg_send![resp, allHeaderFields];
        let headers = headers.as_ref()?;
        dict_entries(headers).into_iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v)
    }
}

/// True si `target` es un salto a un `#ancla` dentro del mismo documento `current`.
fn is_same_document_fragment(current: &str, target: &str) -> bool {
    let Some((t_base, _)) = target.split_once('#') else { return false };
    let c_base = current.split_once('#').map_or(current, |(b, _)| b);
    t_base == c_base
}

/// Lee las parejas clave/valor de texto de un NSDictionary.
///
/// # Safety
/// `dict` es un NSDictionary vivo.
unsafe fn dict_entries(dict: &AnyObject) -> Vec<(String, String)> {
    // SAFETY: `allKeys`, `count`, `objectAtIndex:`, `objectForKey:` de NSDictionary/NSArray.
    unsafe {
        let keys: *mut AnyObject = msg_send![dict, allKeys];
        let Some(keys) = keys.as_ref() else { return Vec::new() };
        let count: usize = msg_send![keys, count];
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let k: *mut AnyObject = msg_send![keys, objectAtIndex: i];
            let Some(k_ref) = k.as_ref() else { continue };
            let v: *mut AnyObject = msg_send![dict, objectForKey: k_ref];
            let Some(v_ref) = v.as_ref() else { continue };
            if let (Some(ks), Some(vs)) = (ns_string(k_ref), ns_string(v_ref)) {
                out.push((ks, vs));
            }
        }
        out
    }
}

/// Construye la cabecera `Cookie` para `url` filtrando los `NSHTTPCookie` de `cookies`.
///
/// # Safety
/// `cookies` es un `NSArray<NSHTTPCookie>` vivo y `url` es un `NSURL` vivo.
unsafe fn matching_cookie_header(cookies: &AnyObject, url: &AnyObject, cross_site: bool) -> Option<String> {
    // SAFETY: API pública de NSArray, NSHTTPCookie y NSURL.
    unsafe {
        let host: *mut NSString = msg_send![url, host];
        let host = host.as_ref()?.to_string();
        let path: *mut NSString = msg_send![url, path];
        let req_path = path.as_ref().map(|p| p.to_string()).filter(|p| !p.is_empty()).unwrap_or_else(|| "/".into());
        let count: usize = msg_send![cookies, count];
        let matched: Retained<AnyObject> = msg_send![class!(NSMutableArray), new];
        for i in 0..count {
            let c: *mut AnyObject = msg_send![cookies, objectAtIndex: i];
            let Some(c_ref) = c.as_ref() else { continue };
            let is_secure: bool = msg_send![c_ref, isSecure];
            if is_secure {
                continue;
            }
            if cross_site && responds(c_ref, sel!(sameSitePolicy)) {
                let samesite: *mut NSString = msg_send![c_ref, sameSitePolicy];
                if samesite.as_ref().is_some_and(|s| s.to_string().eq_ignore_ascii_case("Strict")) {
                    continue;
                }
            }
            let expires: *mut AnyObject = msg_send![c_ref, expiresDate];
            if let Some(exp) = expires.as_ref() {
                let remaining: f64 = msg_send![exp, timeIntervalSinceNow];
                if remaining <= 0.0 {
                    continue;
                }
            }
            let domain: *mut NSString = msg_send![c_ref, domain];
            let cpath: *mut NSString = msg_send![c_ref, path];
            let Some(domain) = domain.as_ref().map(|s| s.to_string()) else { continue };
            let cpath = cpath.as_ref().map(|s| s.to_string()).unwrap_or_else(|| "/".into());
            if cookie_matches(&domain, &cpath, &host, &req_path) {
                let _: () = msg_send![&*matched, addObject: c_ref];
            }
        }
        let n: usize = msg_send![&*matched, count];
        if n == 0 {
            return None;
        }
        let fields: *mut AnyObject = msg_send![class!(NSHTTPCookie), requestHeaderFieldsWithCookies: &*matched];
        let fields = fields.as_ref()?;
        dict_entries(fields).into_iter().find(|(k, _)| k.eq_ignore_ascii_case("cookie")).map(|(_, v)| v)
    }
}

/// Hosts de loopback de esta máquina (para aceptar certificados autofirmados de desarrollo).
fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") || h.eq_ignore_ascii_case("::1") {
        return true;
    }
    if h.len() > 10 && h.as_bytes()[h.len() - 10..].eq_ignore_ascii_case(b".localhost") {
        return true;
    }
    if let Ok(ip) = h.parse::<Ipv4Addr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    if let Ok(ip) = h.parse::<Ipv6Addr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    false
}

/// Hosts de desarrollo local en `http://` donde no debe aplicarse `upgrade-insecure-requests`.
fn is_local_dev_host(host: &str) -> bool {
    if is_loopback_host(host) {
        return true;
    }
    let h = host.trim_end_matches('.');
    (h.len() > 6 && h.as_bytes()[h.len() - 6..].eq_ignore_ascii_case(b".local"))
        || (h.len() > 5 && h.as_bytes()[h.len() - 5..].eq_ignore_ascii_case(b".test"))
}

fn cookie_matches(cookie_domain: &str, cookie_path: &str, host: &str, req_path: &str) -> bool {
    let d = cookie_domain.to_ascii_lowercase();
    let h = host.to_ascii_lowercase();
    let domain_ok = if let Some(bare) = d.strip_prefix('.') { h == bare || h.ends_with(&d) } else { h == d };
    if !domain_ok {
        return false;
    }
    let cp = if cookie_path.is_empty() { "/" } else { cookie_path };
    req_path == cp
        || (req_path.starts_with(cp) && (cp.ends_with('/') || req_path.as_bytes().get(cp.len()) == Some(&b'/')))
}

fn is_upgrade_insecure_directive(directive: &str) -> bool {
    directive.split_whitespace().next().is_some_and(|name| name.eq_ignore_ascii_case("upgrade-insecure-requests"))
}

fn csp_has_upgrade_insecure_requests(csp: &str) -> bool {
    csp.split(',').any(|policy| policy.split(';').any(is_upgrade_insecure_directive))
}

/// Quita solo la directiva `upgrade-insecure-requests` de una cabecera `Content-Security-Policy`
/// (que puede llevar varias políticas separadas por coma), conservando el resto intacto.
/// Devuelve `None` si no queda ninguna directiva.
fn strip_upgrade_insecure_requests(csp: &str) -> Option<String> {
    let policies: Vec<String> = csp
        .split(',')
        .filter_map(|policy| {
            let dirs: Vec<&str> = policy
                .split(';')
                .map(str::trim)
                .filter(|d| !d.is_empty() && !is_upgrade_insecure_directive(d))
                .collect();
            (!dirs.is_empty()).then(|| dirs.join("; "))
        })
        .collect();
    (!policies.is_empty()).then(|| policies.join(", "))
}

/// Quita `upgrade-insecure-requests` de cualquier `<meta http-equiv="Content-Security-Policy" ...>`
/// en HTML. Devuelve `None` si el documento no cambia.
fn strip_meta_upgrade_insecure_requests(html: &str) -> Option<String> {
    const NEEDLE: &[u8] = b"upgrade-insecure-requests";
    if !html.as_bytes().windows(NEEDLE.len()).any(|w| w.eq_ignore_ascii_case(NEEDLE)) {
        return None;
    }
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut last = 0;
    let mut changed = false;
    let mut i = 0;
    while i + 6 < bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1..i + 5].eq_ignore_ascii_case(b"meta") && bytes[i + 5].is_ascii_whitespace() {
            let tag_start = i;
            let mut j = i + 5;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    break;
                }
                j += 1;
            }
            if j >= bytes.len() {
                break;
            }
            let tag_end = j + 1;
            let attrs = parse_html_attrs(html, tag_start + 5, j);
            let is_csp = attrs.iter().any(|(name, vs, ve)| {
                name.eq_ignore_ascii_case("http-equiv")
                    && html[*vs..*ve].trim().eq_ignore_ascii_case("content-security-policy")
            });
            if is_csp {
                if let Some((_, vs, ve)) = attrs.iter().find(|(name, _, _)| name.eq_ignore_ascii_case("content")) {
                    let content = &html[*vs..*ve];
                    if csp_has_upgrade_insecure_requests(content) {
                        changed = true;
                        match strip_upgrade_insecure_requests(content) {
                            Some(cleaned) => {
                                out.push_str(&html[last..*vs]);
                                out.push_str(&cleaned);
                                last = *ve;
                            },
                            None => {
                                out.push_str(&html[last..tag_start]);
                                last = tag_end;
                            },
                        }
                    }
                }
            }
            i = tag_end;
            continue;
        }
        i += 1;
    }
    if !changed {
        return None;
    }
    out.push_str(&html[last..]);
    Some(out)
}

/// Atributos `(nombre, inicio_valor, fin_valor)` dentro del rango `start..end` de una etiqueta HTML.
fn parse_html_attrs(html: &str, start: usize, end: usize) -> Vec<(&str, usize, usize)> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut i = start;
    while i < end {
        while i < end && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= end {
            break;
        }
        let name_start = i;
        while i < end && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'/' {
            i += 1;
        }
        let name = &html[name_start..i];
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < end && bytes[i] == b'=' {
            i += 1;
            while i < end && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < end && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let vs = i;
                while i < end && bytes[i] != q {
                    i += 1;
                }
                let ve = i;
                if i < end {
                    i += 1;
                }
                out.push((name, vs, ve));
            } else {
                let vs = i;
                while i < end && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                out.push((name, vs, i));
            }
        }
    }
    out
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

/// `underPageBackgroundColor` de la vista, en sRGB.
///
/// # Safety
/// `view` es un `WKWebView` vivo, en el hilo principal.
unsafe fn set_under_page(view: &AnyObject, rgb: [f64; 3]) {
    // SAFETY: lo garantiza quien llama; el selector se comprueba antes.
    unsafe {
        if responds(view, sel!(setUnderPageBackgroundColor:)) {
            let [r, g, b] = rgb.map(|v| v.clamp(0.0, 1.0));
            let color: *mut AnyObject =
                msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: 1.0f64];
            let _: () = msg_send![view, setUnderPageBackgroundColor: color];
        }
    }
}

/// `_setBackgroundColor:` de la vista, en sRGB (el fondo de su capa de respaldo).
///
/// # Safety
/// `view` es un `WKWebView` vivo, en el hilo principal.
unsafe fn set_background_color(view: &AnyObject, rgb: [f64; 3]) {
    // SAFETY: lo garantiza quien llama; el selector (privado) se comprueba antes.
    unsafe {
        if responds(view, sel!(_setBackgroundColor:)) {
            let [r, g, b] = rgb.map(|v| v.clamp(0.0, 1.0));
            let color: *mut AnyObject =
                msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: 1.0f64];
            let _: () = msg_send![view, _setBackgroundColor: color];
        }
    }
}

/// `_setDrawsBackground:` de la vista. Apagado mientras no hay documento real pintado para que
/// WebKit no muestre su lienzo blanco por defecto antes de cargar la página.
///
/// # Safety
/// `view` es un `WKWebView` vivo, en el hilo principal.
unsafe fn set_draws_background(view: &AnyObject, draws: bool) {
    // SAFETY: lo garantiza quien llama; el selector (privado) se comprueba antes.
    unsafe {
        if responds(view, sel!(_setDrawsBackground:)) {
            let _: () = msg_send![view, _setDrawsBackground: draws];
        }
    }
}

fn is_blank_url(url: Option<&str>) -> bool {
    match url.map(str::trim) {
        None | Some("") => true,
        Some(u) => u.eq_ignore_ascii_case("about:blank"),
    }
}

/// Apaga `drawsBackground` y marca la vista como sin pintar (p. ej. al ir a `about:blank` o tras
/// morir el proceso de contenido).
///
/// # Safety
/// `view` es un `WKWebView` vivo, en el hilo principal.
unsafe fn hide_background(view: &AnyObject) {
    let id = view as *const AnyObject as usize;
    NAV.with(|nav| {
        if let Some(st) = nav.borrow_mut().get_mut(&id) {
            st.painted = false;
        }
    });
    // SAFETY: lo garantiza quien llama.
    unsafe { set_draws_background(view, false) };
}

/// Activa `drawsBackground` una vez que WebKit haya presentado la primera página real, de modo que
/// las páginas sin CSS de fondo sigan siendo legibles pero abrir el navegador nunca dé destello
/// blanco.
///
/// # Safety
/// `view` es un `WKWebView` vivo, en el hilo principal.
unsafe fn reveal_background(view: &AnyObject) {
    let id = view as *const AnyObject as usize;
    let gen = NAV.with(|nav| {
        let map = nav.borrow();
        let st = map.get(&id)?;
        (!st.painted && !st.rewriting).then_some(st.gen)
    });
    let Some(gen) = gen else { return };
    // SAFETY: `view` es un `WKWebView` vivo en el hilo principal.
    let url = unsafe {
        let u: *mut AnyObject = msg_send![view, URL];
        u.as_ref().and_then(|u| url_string(u))
    };
    if is_blank_url(url.as_deref()) {
        return;
    }
    // SAFETY: `view` es vivo en el hilo principal; el bloque lo retiene hasta el siguiente frame.
    let Some(view_ret) = (unsafe { Retained::retain(view as *const AnyObject as *mut AnyObject) }) else {
        return;
    };
    let finish = move |v: &AnyObject| {
        let should = NAV.with(|nav| {
            let map = nav.borrow();
            map.get(&id).is_some_and(|st| st.gen == gen && !st.rewriting && !st.painted)
        });
        if !should {
            return;
        }
        // SAFETY: `v` está retenido y corremos en el hilo principal.
        let url = unsafe {
            let u: *mut AnyObject = msg_send![v, URL];
            u.as_ref().and_then(|u| url_string(u))
        };
        if is_blank_url(url.as_deref()) {
            return;
        }
        NAV.with(|nav| {
            if let Some(st) = nav.borrow_mut().get_mut(&id) {
                st.painted = true;
            }
        });
        // SAFETY: `v` es un `WKWebView` vivo en el hilo principal.
        unsafe { set_draws_background(v, true) };
        emit(v, Event::Changed);
    };
    // SAFETY: `view_ret` es vivo en el hilo principal; el selector privado se comprueba antes.
    unsafe {
        if responds(&view_ret, sel!(_doAfterNextPresentationUpdate:)) {
            let held = view_ret.clone();
            let block = RcBlock::new(move || {
                finish(&held);
            });
            let _: () = msg_send![&*view_ret, _doAfterNextPresentationUpdate: &*block];
        } else {
            finish(&view_ret);
        }
    }
}

/// Una transacción de Core Animation sin animaciones implícitas, mientras viva. La capa de la
/// página cuelga de la de Metal, que pone winit y no gestiona AppKit: sin esto, ponerla o
/// quitarla se funde sola en un cuarto de segundo (se veía apagarse encima del panel ampliado).
struct Quiet;

impl Quiet {
    fn new() -> Quiet {
        // SAFETY: hilo principal (las vistas no salen de él); `commit` en `drop`.
        unsafe {
            let tx = class!(CATransaction);
            let _: () = msg_send![tx, begin];
            let _: () = msg_send![tx, setDisableActions: true];
        }
        Quiet
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        // SAFETY: cierra la que abrió `new`, en el mismo hilo.
        unsafe {
            let _: () = msg_send![class!(CATransaction), commit];
        }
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

/// La versión de Safari instalada (`27.2`), para que el User-Agent sea el suyo y no se quede atrás.
/// Se lee una vez. Sin Safari, la de macOS: desde la 26 llevan el mismo número.
fn safari_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        // SAFETY: API pública de Foundation con sus firmas; el valor se comprueba que es un
        // `NSString` antes de leerlo.
        let safari = unsafe {
            let path = NSString::from_str("/Applications/Safari.app");
            let key = NSString::from_str("CFBundleShortVersionString");
            let bundle: Option<Retained<AnyObject>> = msg_send![class!(NSBundle), bundleWithPath: &*path];
            let value: Option<Retained<AnyObject>> =
                bundle.and_then(|b| msg_send![&*b, objectForInfoDictionaryKey: &*key]);
            value.and_then(|v| v.downcast::<NSString>().ok()).map(|v| v.to_string())
        };
        safari.filter(|v| v.starts_with(|c: char| c.is_ascii_digit())).unwrap_or_else(|| {
            let os = NSProcessInfo::processInfo().operatingSystemVersion();
            format!("{}.{}", os.majorVersion, os.minorVersion)
        })
    })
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
                let ua = NSString::from_str(&format!("Version/{} Safari/605.1.15", safari_version()));
                let _: () = msg_send![&*config, setApplicationNameForUserAgent: &*ua];
            }
            // No forzar HTTPS en servidores locales o recursos HTTP de desarrollo.
            if responds(&config, sel!(setUpgradeKnownHostsToHTTPS:)) {
                let _: () = msg_send![&*config, setUpgradeKnownHostsToHTTPS: false];
            }
            // Como Safari: `window.open` solo con un gesto del usuario. De serie una app deja que la
            // página (y los iframes que lleve) pida ventanas cuando quiera.
            let prefs: *mut AnyObject = msg_send![&*config, preferences];
            if let Some(p) = prefs.as_ref() {
                let _: () = msg_send![p, setJavaScriptCanOpenWindowsAutomatically: false];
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
            // Que un script no se lleve el teclado con `focus()` o `autofocus`: dentro de la página
            // cambia el elemento activo, pero la vista no le pide el foco a la ventana. Es API
            // privada; sin ella queda `become_first_responder`.
            if responds(&view, sel!(_setShouldSuppressFirstResponderChanges:)) {
                let _: () = msg_send![&*view, _setShouldSuppressFirstResponderChanges: true];
            }
            set_draws_background(&view, false);
            set_background_color(&view, bg);
            set_under_page(&view, bg);
            for key in OBSERVED {
                let key = NSString::from_str(key);
                let none: *mut c_void = std::ptr::null_mut();
                let _: () =
                    msg_send![&*view, addObserver: &*delegate, forKeyPath: &*key, options: 0usize, context: none];
            }
            view
        };
        let id = &*view as *const AnyObject as usize;
        NAV.with(|nav| {
            nav.borrow_mut().entry(id).or_default();
        });
        Some(View { view, console: console.to_string() })
    }

    /// Identificador de la vista: el que llega con sus `Event`.
    pub fn id(&self) -> usize {
        &*self.view as *const AnyObject as usize
    }

    /// True una vez que la vista ha presentado su primera página real (y ya dibuja su fondo).
    pub fn painted(&self) -> bool {
        let id = self.id();
        NAV.with(|nav| nav.borrow().get(&id).is_some_and(|st| st.painted))
    }

    /// Su sitio dentro de la vista que la contiene, en puntos.
    pub fn set_frame(&self, [x, y, w, h]: [f64; 4]) {
        let r = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let _quiet = Quiet::new();
        // SAFETY: vista viva, hilo principal (la vista no sale de él).
        unsafe {
            let _: () = msg_send![&*self.view, setFrame: r];
        }
    }

    /// Su opacidad (0 a 1), para fundirla.
    pub fn set_alpha(&self, alpha: f64) {
        let _quiet = Quiet::new();
        // SAFETY: vista viva, hilo principal (la vista no sale de él).
        unsafe {
            let _: () = msg_send![&*self.view, setAlphaValue: alpha];
        }
    }

    /// Está dentro de `host`.
    pub fn is_in(&self, host: &NSView) -> bool {
        // SAFETY: vista viva, hilo principal; solo se compara el puntero.
        let sup: *mut AnyObject = unsafe { msg_send![&*self.view, superview] };
        std::ptr::eq(sup.cast_const(), (host as *const NSView).cast::<AnyObject>())
    }

    /// La pone dentro de `host`, de golpe (ver `Quiet`).
    pub fn add_to(&self, host: &NSView) {
        let _quiet = Quiet::new();
        // SAFETY: vistas vivas, hilo principal.
        unsafe {
            let _: () = msg_send![host, addSubview: &*self.view];
        }
    }

    /// La quita de la vista en la que esté, de golpe (ver `Quiet`).
    pub fn remove(&self) {
        let _quiet = Quiet::new();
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

    /// Lo que va encima de ella sin ser una vista (lo pinta Metal, debajo de todas): cajas en
    /// puntos de la vista que la contiene, con su radio. Ahí la página no se ve (máscara de su
    /// capa) ni recibe el ratón (`hitTest:`). Con `holes` vacío, entera.
    pub fn set_holes(&self, holes: &[([f64; 4], f64)]) {
        let id = self.id();
        let rect = |[x, y, w, h]: [f64; 4]| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        HOLES.with(|h| {
            let mut h = h.borrow_mut();
            if holes.is_empty() {
                h.remove(&id);
            } else {
                h.insert(id, holes.iter().map(|(r, _)| rect(*r)).collect());
            }
        });
        // SAFETY: vista y capa vivas, hilo principal; `setPath:` retiene el camino, que se suelta
        // aquí.
        unsafe {
            let layer: *mut AnyObject = msg_send![&*self.view, layer];
            let Some(layer) = layer.as_ref() else { return };
            let Some(shape_cls) = AnyClass::get(c"CAShapeLayer") else { return };
            let tx = class!(CATransaction);
            let _: () = msg_send![tx, begin];
            let _: () = msg_send![tx, setDisableActions: true];
            if holes.is_empty() {
                let none: *mut AnyObject = std::ptr::null_mut();
                let _: () = msg_send![layer, setMask: none];
            } else {
                let frame: NSRect = msg_send![&*self.view, frame];
                let bounds: NSRect = msg_send![layer, bounds];
                // Las cajas llegan con la y hacia abajo (la vista de winit está volteada). La
                // máscara se pinta como una subcapa: volteada si lo está la capa que la lleva
                // (por sus capas de arriba, `contentsAreFlipped`) o su geometría, no ambas.
                let inherited: Bool = msg_send![layer, contentsAreFlipped];
                let own: Bool = msg_send![layer, isGeometryFlipped];
                let flipped = inherited.as_bool() != own.as_bool();
                let local: Vec<(NSRect, f64)> = holes
                    .iter()
                    .map(|&([x, y, w, h], r)| {
                        let top = y - frame.origin.y;
                        let y = if flipped { top } else { bounds.size.height - top - h };
                        (rect([x - frame.origin.x, y, w, h]), r)
                    })
                    .collect();
                let mut mask: *mut AnyObject = msg_send![layer, mask];
                let is_shape = mask.as_ref().is_some_and(|m| {
                    let k: Bool = msg_send![m, isKindOfClass: shape_cls];
                    k.as_bool()
                });
                if !is_shape {
                    let m: Retained<AnyObject> = msg_send![shape_cls, new];
                    let _: () = msg_send![layer, setMask: &*m];
                    mask = Retained::as_ptr(&m).cast_mut();
                }
                if let (Some(m), Some(path)) = (mask.as_ref(), path_without(bounds.size, &local)) {
                    let _: () = msg_send![m, setFrame: bounds];
                    let _: () = msg_send![m, setPath: path];
                    CGPathRelease(path);
                }
            }
            let _: () = msg_send![tx, commit];
        }
    }

    /// Le da el foco del teclado. Solo así (o con un clic en ella) lo recibe la página: ver
    /// `become_first_responder`.
    pub fn focus(&self) {
        FOCUSING.set(self.id());
        // SAFETY: vista y ventana vivas, hilo principal.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            if let Some(w) = window.as_ref() {
                let _: bool = msg_send![w, makeFirstResponder: &*self.view];
            }
        }
        FOCUSING.set(0);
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
        cancel_rewrite(self.id());
        forget_crashes(self.id());
        // SAFETY: objetos de Foundation y WebKit vivos, hilo principal.
        unsafe {
            let s = NSString::from_str(url);
            let u: *mut AnyObject = msg_send![class!(NSURL), URLWithString: &*s];
            let Some(u) = u.as_ref() else { return };
            let req: *mut AnyObject = msg_send![class!(NSURLRequest), requestWithURL: u];
            let Some(req) = req.as_ref() else { return };
            NAV.with(|nav| nav.borrow_mut().entry(self.id()).or_default().asked_host = request_host(req));
            let _: *mut AnyObject = msg_send![&*self.view, loadRequest: req];
        }
    }

    /// Carga `html` como si viniera de `base` (su origen: rutas relativas, `fetch` y WebSocket
    /// van a ese servidor).
    pub fn load_html(&self, html: &str, base: &str) {
        cancel_rewrite(self.id());
        // SAFETY: objetos de Foundation y WebKit vivos, hilo principal; `baseURL:` admite nil.
        unsafe {
            let s = NSString::from_str(html);
            let b = NSString::from_str(base);
            let u: *mut AnyObject = msg_send![class!(NSURL), URLWithString: &*b];
            let _: *mut AnyObject = msg_send![&*self.view, loadHTMLString: &*s, baseURL: u];
        }
    }

    pub fn reload(&self) {
        cancel_rewrite(self.id());
        forget_crashes(self.id());
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, reload];
        }
    }

    pub fn stop(&self) {
        cancel_rewrite(self.id());
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let _: () = msg_send![&*self.view, stopLoading];
        }
    }

    pub fn back(&self) {
        cancel_rewrite(self.id());
        // SAFETY: vista viva, hilo principal.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, goBack];
        }
    }

    pub fn forward(&self) {
        cancel_rewrite(self.id());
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
        let wk_loading: bool = unsafe { msg_send![&*self.view, isLoading] };
        wk_loading || is_rewriting(self.id())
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

    /// El color que se ve donde no llega la página (al tirar más allá del final, o a la derecha
    /// y debajo de lo maquetado con `set_layout_size`).
    pub fn set_under_page(&self, rgb: [f64; 3]) {
        // SAFETY: vista viva, hilo principal.
        unsafe { set_under_page(&self.view, rgb) }
    }

    /// Maqueta la página a `size` (puntos) aunque la vista tenga otro tamaño, o (`None`) al de la
    /// vista, como siempre. false si esta versión de WebKit no lo permite (API privada).
    pub fn set_layout_size(&self, size: Option<[f64; 2]>) -> bool {
        // SAFETY: vista viva, hilo principal; los selectores (privados) se comprueban antes:
        // `_setFixedLayoutSize:` con un `CGSize` y `_setLayoutMode:` con un `_WKLayoutMode`
        // (`NSInteger`: 0, el de la vista; 1, el fijo).
        unsafe {
            if !responds(&self.view, sel!(_setLayoutMode:)) || !responds(&self.view, sel!(_setFixedLayoutSize:)) {
                return false;
            }
            match size {
                Some([w, h]) => {
                    let _: () = msg_send![&*self.view, _setFixedLayoutSize: NSSize::new(w, h)];
                    let _: () = msg_send![&*self.view, _setLayoutMode: 1isize];
                },
                None => {
                    let _: () = msg_send![&*self.view, _setLayoutMode: 0isize];
                },
            }
        }
        true
    }

    /// Si se puede maquetar a otro tamaño que el de la vista (`set_layout_size`).
    pub fn can_fix_layout(&self) -> bool {
        // SAFETY: vista viva, hilo principal.
        unsafe { responds(&self.view, sel!(_setLayoutMode:)) && responds(&self.view, sel!(_setFixedLayoutSize:)) }
    }

    /// Con `false`, WebKit pinta, anima y reproduce aunque la ventana esté tapada (por otra app,
    /// en otro escritorio…), como si se viera. Por defecto, `true`.
    pub fn set_occlusion_detection(&self, on: bool) {
        // SAFETY: vista viva, hilo principal; el selector (privado) se comprueba antes.
        unsafe {
            if responds(&self.view, sel!(_setWindowOcclusionDetectionEnabled:)) {
                let _: () = msg_send![&*self.view, _setWindowOcclusionDetectionEnabled: on];
            }
        }
    }

    /// Está en una ventana puesta en pantalla (aunque esté tapada): sin eso WebKit no pinta. No
    /// lo está fuera de una ventana, ni con la ventana minimizada o la app oculta (⌘H).
    pub fn in_visible_window(&self) -> bool {
        // SAFETY: vista viva, hilo principal; `window` puede ser nil.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            match window.as_ref() {
                Some(w) => msg_send![w, isVisible],
                None => false,
            }
        }
    }

    /// Captura lo que se ve de la página, en PNG con un píxel por píxel CSS. `done` se llama una
    /// vez, en el hilo principal.
    pub fn snapshot(&self, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        self.snapshot_area(None, 1.0, done);
    }

    /// Como `snapshot`, de la parte `rect` de la vista (en puntos, desde arriba a la izquierda) y a
    /// `scale` de su tamaño (1: un píxel por píxel CSS).
    pub fn snapshot_area(
        &self,
        rect: Option<[f64; 4]>,
        scale: f64,
        done: impl FnOnce(Result<Vec<u8>, String>) + 'static,
    ) {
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
            let backing: f64 = window.as_ref().map_or(1.0, |w| msg_send![w, backingScaleFactor]);
            let bounds: NSRect = msg_send![&*self.view, bounds];
            let mut wide = bounds.size.width;
            if let Some(rect) = rect {
                // `rect` va en el sistema de la vista, que en WKWebView va de arriba abajo. Lo dice
                // la página: fuera de la vista no hay nada que capturar, solo memoria que gastar.
                let [x, y, w, h] = within(rect, [bounds.size.width, bounds.size.height]);
                let r = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
                let _: () = msg_send![&*config, setRect: r];
                wide = r.size.width;
            }
            let wide = (wide * scale.clamp(0.05, 1.0) / backing.max(1.0)).max(1.0);
            let width: *mut AnyObject = msg_send![class!(NSNumber), numberWithDouble: wide];
            let _: () = msg_send![&*config, setSnapshotWidth: width];
            let _: () = msg_send![&*self.view, takeSnapshotWithConfiguration: &*config, completionHandler: &*block];
        }
    }

    /// Ejecuta en la página el cuerpo de una función asíncrona (`return`, `await`) y devuelve lo
    /// que devuelva, como texto. Si un cuerpo no es JavaScript válido (`SyntaxError`, que salta
    /// antes de ejecutar nada), prueba el siguiente. `done` se llama una vez, en el hilo principal.
    ///
    /// `gesture`: cuenta como si lo hiciera el usuario (abrir ventanas, copiar…). Solo para lo que
    /// actúa en la página: al mirarla se ejecuta también código suyo (los métodos que haya
    /// cambiado), que se aprovecharía.
    pub fn eval(&self, bodies: Vec<String>, gesture: bool, done: impl FnOnce(Result<String, String>) + 'static) {
        run_js(self.view.clone(), bodies.into(), Run { isolated: false, gesture }, Box::new(done));
    }

    /// Igual que `eval`, pero en `WKContentWorld.defaultClientWorld` (aislado de los scripts de la página).
    pub fn eval_isolated(&self, bodies: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
        run_js(self.view.clone(), bodies.into(), Run { isolated: true, gesture: false }, Box::new(done));
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let id = self.id();
        cancel_rewrite(id);
        NAV.with(|nav| nav.borrow_mut().remove(&id));
        HOLES.with(|h| h.borrow_mut().remove(&id));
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
                    if let Some(world_cls) = AnyClass::get(c"WKContentWorld") {
                        if responds(ucc, sel!(removeScriptMessageHandlerForName:contentWorld:)) {
                            let client_world: *mut AnyObject = msg_send![world_cls, defaultClientWorld];
                            let picker = NSString::from_str(PICKER_HANDLER);
                            let _: () = msg_send![
                                ucc,
                                removeScriptMessageHandlerForName: &*picker,
                                contentWorld: client_world
                            ];
                        }
                    }
                }
            }
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![&*self.view, setNavigationDelegate: none];
            let _: () = msg_send![&*self.view, setUIDelegate: none];
            let _: () = msg_send![&*self.view, stopLoading];
            let _quiet = Quiet::new();
            let _: () = msg_send![&*self.view, removeFromSuperview];
        }
    }
}

/// La parte de `[x, y, ancho, alto]` que cae en una vista de `size`, de al menos un punto.
fn within([x, y, w, h]: [f64; 4], [vw, vh]: [f64; 2]) -> [f64; 4] {
    let side = |at: f64, len: f64, max: f64| {
        let max = max.max(1.0);
        let from = at.clamp(0.0, max - 1.0);
        (from, (at + len).clamp(from + 1.0, max) - from)
    };
    let ((x, w), (y, h)) = (side(x, w, vw), side(y, h, vh));
    [x, y, w, h]
}

type JsDone = Box<dyn FnOnce(Result<String, String>)>;

/// Lo que puede devolver la página, en unidades UTF-16. Lo decide ella (también el JSON que arma
/// midterm, si cambia `JSON.stringify`) y se convierte en el hilo de la ventana.
const RESULT_MAX: usize = 2_000_000;

/// Lo que se lee de una excepción de la página, que lleva el texto que ella quiera.
const ERROR_MAX: usize = 10_000;

/// Lo que devuelve un script, como texto. Una lista o un objeto no: su descripción puede ocupar
/// mucho más que ellos (el mismo texto, repetido), y quien los quiere los pide en JSON.
///
/// # Safety
/// `v` es un objeto vivo.
unsafe fn script_text(v: &AnyObject) -> Result<String, String> {
    if let Some(s) = v.downcast_ref::<NSString>() {
        return if s.length() > RESULT_MAX {
            Err("The page returned too much data.".into())
        } else {
            Ok(s.to_string())
        };
    }
    // SAFETY: `isKindOfClass:` y `description` son de NSObject.
    unsafe {
        let simple = [class!(NSNumber), class!(NSNull), class!(NSDate)];
        if !simple.iter().any(|&c| msg_send![v, isKindOfClass: c]) {
            return Err("The script returned an object: use JSON.stringify.".into());
        }
        let d: *mut NSString = msg_send![v, description];
        Ok(d.as_ref().map(|d| d.to_string()).unwrap_or_default())
    }
}

/// Dónde se ejecuta un script (el mundo de la página o uno aislado) y si cuenta como un gesto.
#[derive(Clone, Copy)]
struct Run {
    isolated: bool,
    gesture: bool,
}

fn run_js(view: Retained<AnyObject>, mut bodies: VecDeque<String>, run: Run, done: JsDone) {
    let sel = sel!(_callAsyncJavaScript:arguments:inFrame:inContentWorld:withUserGesture:completionHandler:);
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
                        return run_js(target.clone(), rest, run, done);
                    }
                    Err(msg)
                },
                (None, Some(v)) => script_text(v),
                (None, None) => Ok("undefined".into()),
            }
        };
        done(r);
    });
    // SAFETY: vista viva, hilo principal; argumentos y marco nulos son el marco principal sin
    // argumentos. WebKit llama al bloque en el hilo principal.
    unsafe {
        let world: *mut AnyObject =
            if run.isolated { msg_send![world, defaultClientWorld] } else { msg_send![world, pageWorld] };
        let src = NSString::from_str(&body);
        let none: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![
            &*view,
            _callAsyncJavaScript: &*src,
            arguments: none,
            inFrame: none,
            inContentWorld: world,
            withUserGesture: run.gesture,
            completionHandler: &*block
        ];
    }
}

/// Pone `script` y el manejador `name` en la configuración de una vista nueva, además del
/// manejador aislado `midtermPicker` en `WKContentWorld.defaultClientWorld`.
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
        if let Some(world_cls) = AnyClass::get(c"WKContentWorld") {
            if responds(ucc, sel!(addScriptMessageHandler:contentWorld:name:)) {
                let client_world: *mut AnyObject = msg_send![world_cls, defaultClientWorld];
                let picker = NSString::from_str(PICKER_HANDLER);
                let _: () = msg_send![
                    ucc,
                    addScriptMessageHandler: delegate,
                    contentWorld: client_world,
                    name: &*picker
                ];
            }
        }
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

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn host_checks_do_not_panic_on_multibyte_utf8() {
        for host in ["éééééé", "éééééé.localhost", "ña.local", "ññ.test", "🚀.local", "aéaéaéaéaéa"]
        {
            let _ = is_loopback_host(host);
            let _ = is_local_dev_host(host);
        }
        assert!(is_loopback_host("é.localhost"));
        assert!(is_local_dev_host("é.local"));
        assert!(is_local_dev_host("é.test"));
    }

    #[test]
    fn same_site_cookies_need_a_known_source() {
        let hop = |ours, redirect, source, target| comes_from_elsewhere(&Hop { ours, redirect, source, target });
        let local = Some("localhost");
        // Una página, un iframe de origen opaco y midterm (con cualquier página abierta).
        assert!(!hop(false, None, Some("LOCALHOST"), local));
        assert!(hop(false, None, Some("evil.example"), local));
        assert!(hop(false, None, None, local));
        assert!(!hop(true, None, Some("evil.example"), local) && !hop(true, None, None, local));
        // Redirecciones: vale si no ha salido de su sitio en ningún momento.
        assert!(!hop(false, Some((false, local)), None, local));
        assert!(hop(false, Some((true, local)), local, local));
        assert!(hop(false, Some((false, Some("evil.example"))), local, local));
        assert!(!hop(false, None, None, None));
    }

    #[test]
    fn a_page_that_keeps_crashing_stops_reloading() {
        let (mut crashes, start) = (VecDeque::new(), Instant::now());
        let mut at = |s: u64| may_reload(&mut crashes, start + Duration::from_secs(s));
        assert!(at(0) && at(1));
        assert!(!at(2) && !at(3));
        // Fallos sueltos, separados: se recarga siempre.
        assert!((2..50).all(|i| at(i * 40)));
    }

    #[test]
    fn nav_scheme_allowlist_blocks_dangerous_schemes() {
        for ok in ["http", "HTTPS", "about", "blob", "data"] {
            assert!(allowed_nav_scheme(ok), "{ok}");
        }
        for bad in ["file", "smb", "vscode", "ssh", "javascript", "tel"] {
            assert!(!allowed_nav_scheme(bad), "{bad}");
        }
    }
}

/// El mensaje de un NSError de WebKit: el de la excepción de JavaScript si lo hay.
///
/// # Safety
/// `e` es un NSError vivo.
unsafe fn error_text(e: &AnyObject) -> String {
    let cut = |s: &NSString| {
        let n = s.length().min(ERROR_MAX);
        let mut units = vec![0u16; n];
        // SAFETY: `n` unidades caben en `units` y están dentro del texto.
        let _: () = unsafe { msg_send![s, getCharacters: units.as_mut_ptr(), range: NSRange::new(0, n)] };
        String::from_utf16_lossy(&units)
    };
    // SAFETY: métodos de NSError y NSDictionary.
    unsafe {
        let info: *mut AnyObject = msg_send![e, userInfo];
        if let Some(info) = info.as_ref() {
            let key = NSString::from_str("WKJavaScriptExceptionMessage");
            let m: *mut AnyObject = msg_send![info, objectForKey: &*key];
            if let Some(m) = m.as_ref().and_then(|m| m.downcast_ref::<NSString>()) {
                return cut(m);
            }
        }
        let d: *mut NSString = msg_send![e, localizedDescription];
        d.as_ref().map(cut).unwrap_or_else(|| "Unknown error.".into())
    }
}

#[cfg(test)]
mod tests {
    use objc2::sel;

    use super::*;

    #[test]
    fn webkit_classes_register() {
        let view = super::web_class().expect("MidtermWebView");
        assert!(view.instance_method(sel!(performKeyEquivalent:)).is_some());
        // El nuestro, no el de WebKit: sin él, ⌘C y compañía no llegan al menú (`do_command`).
        let command = |c: &AnyClass| c.instance_method(sel!(doCommandBySelector:)).map(|m| m.implementation() as usize);
        assert_ne!(command(view), command(wk().unwrap()));
        let delegate = super::delegate().expect("MidtermWebDelegate");
        assert!(delegate.class().instance_method(sel!(webView:didFinishNavigation:)).is_some());
        assert!(delegate
            .class()
            .instance_method(sel!(webView:decidePolicyForNavigationAction:decisionHandler:))
            .is_some());
        assert!(delegate
            .class()
            .instance_method(sel!(webView:decidePolicyForNavigationResponse:decisionHandler:))
            .is_some());
        assert!(delegate
            .class()
            .instance_method(sel!(webView:didReceiveAuthenticationChallenge:completionHandler:))
            .is_some());
    }

    #[test]
    fn captures_stay_inside_the_view() {
        let size = [800.0, 600.0];
        assert_eq!(within([10.0, 20.0, 30.0, 40.0], size), [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(within([-5.0, 590.0, 30.0, 40.0], size), [0.0, 590.0, 25.0, 10.0]);
        assert_eq!(within([0.0, 0.0, 2e4, 2e4], size), [0.0, 0.0, 800.0, 600.0]);
        assert_eq!(within([9e9, -9e9, 0.0, 0.0], size), [799.0, 0.0, 1.0, 1.0]);
        assert_eq!(within([0.0, 0.0, 10.0, 10.0], [0.0, 0.0]), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn detects_local_and_loopback_hosts() {
        for h in ["localhost", "LOCALHOST", "app.localhost", "127.0.0.1", "127.0.1.5", "0.0.0.0", "::1", "[::1]"] {
            assert!(is_loopback_host(h), "{h} should be loopback");
            assert!(is_local_dev_host(h), "{h} should be local dev");
        }
        for h in ["myapp.local", "myapp.test", "dev.example.test."] {
            assert!(!is_loopback_host(h), "{h} should not be loopback");
            assert!(is_local_dev_host(h), "{h} should be local dev");
        }
        for h in ["example.com", "localhost.evil.com", "127.evil.com", "test.com", "local.dev"] {
            assert!(!is_loopback_host(h), "{h} should not be loopback");
            assert!(!is_local_dev_host(h), "{h} should not be local dev");
        }
    }

    #[test]
    fn strips_upgrade_insecure_requests_from_csp_header() {
        assert!(!csp_has_upgrade_insecure_requests("default-src 'self'; script-src 'self'"));
        assert!(csp_has_upgrade_insecure_requests("upgrade-insecure-requests"));
        assert!(csp_has_upgrade_insecure_requests("default-src 'self'; Upgrade-Insecure-Requests; img-src *"));
        assert!(csp_has_upgrade_insecure_requests("default-src 'self', upgrade-insecure-requests"));

        assert_eq!(strip_upgrade_insecure_requests("upgrade-insecure-requests"), None);
        assert_eq!(strip_upgrade_insecure_requests("  Upgrade-Insecure-Requests ; "), None);
        assert_eq!(
            strip_upgrade_insecure_requests("default-src 'self'; upgrade-insecure-requests; script-src 'self'")
                .as_deref(),
            Some("default-src 'self'; script-src 'self'")
        );
        assert_eq!(
            strip_upgrade_insecure_requests("default-src 'self', upgrade-insecure-requests").as_deref(),
            Some("default-src 'self'")
        );
        assert_eq!(
            strip_upgrade_insecure_requests("default-src 'self', script-src 'self'; upgrade-insecure-requests")
                .as_deref(),
            Some("default-src 'self', script-src 'self'")
        );
    }

    #[test]
    fn strips_upgrade_insecure_requests_from_meta_csp() {
        let plain = "<html><head><title>Hi</title></head><body>ok</body></html>";
        assert_eq!(strip_meta_upgrade_insecure_requests(plain), None);

        let only_uir = r#"<html><head><meta http-equiv="Content-Security-Policy" content="upgrade-insecure-requests"><title>Hi</title></head></html>"#;
        assert_eq!(
            strip_meta_upgrade_insecure_requests(only_uir).as_deref(),
            Some("<html><head><title>Hi</title></head></html>")
        );

        let mixed = r#"<meta content="default-src 'self'; upgrade-insecure-requests; script-src 'self'" http-equiv='content-security-policy' />"#;
        assert_eq!(
            strip_meta_upgrade_insecure_requests(mixed).as_deref(),
            Some(r#"<meta content="default-src 'self'; script-src 'self'" http-equiv='content-security-policy' />"#)
        );

        // No toca texto del cuerpo ni otras etiquetas meta.
        let body_text =
            r#"<meta name="description" content="upgrade-insecure-requests"><p>upgrade-insecure-requests</p>"#;
        assert_eq!(strip_meta_upgrade_insecure_requests(body_text), None);
    }

    #[test]
    fn matches_cookies_by_domain_and_path() {
        assert!(cookie_matches("localhost", "/", "localhost", "/app/page"));
        assert!(cookie_matches(".localhost", "/app", "sub.localhost", "/app/page"));
        assert!(cookie_matches(".localhost", "/app", "localhost", "/app"));
        assert!(!cookie_matches(".localhost", "/app", "localhost", "/apple"));
        assert!(!cookie_matches("other.local", "/", "localhost", "/"));
    }

    #[test]
    fn detects_same_document_fragment_navigation() {
        assert!(is_same_document_fragment("http://localhost:3000/docs", "http://localhost:3000/docs#intro"));
        assert!(is_same_document_fragment("http://localhost:3000/docs#a", "http://localhost:3000/docs#b"));
        assert!(!is_same_document_fragment("http://localhost:3000/docs", "http://localhost:3000/docs"));
        assert!(!is_same_document_fragment("http://localhost:3000/a", "http://localhost:3000/b#intro"));
    }

    #[test]
    fn detects_blank_urls() {
        assert!(is_blank_url(None));
        assert!(is_blank_url(Some("")));
        assert!(is_blank_url(Some("   ")));
        assert!(is_blank_url(Some("about:blank")));
        assert!(is_blank_url(Some("ABOUT:BLANK")));
        assert!(!is_blank_url(Some("http://localhost:3000/")));
        assert!(!is_blank_url(Some("https://midu.dev")));
    }
}
