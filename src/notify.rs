//! Avisos del Centro de notificaciones de macOS: un agente te necesita o ha terminado mientras
//! usas otra app. Pulsar el aviso trae Midterm al frente con el panel de ese agente.
//!
//! UserNotifications por el runtime de Objective‑C, sin dependencias nuevas. Solo funciona dentro
//! de Midterm.app: el sistema pide un identificador de bundle (con `cargo run` no hay, y
//! `UNUserNotificationCenter` lanzaría una excepción), así que sin él no se hace nada.

use std::sync::OnceLock;

/// Lo que se hace al pulsar un aviso: recibe el panel.
type OnClick = Box<dyn Fn(usize) + Send + Sync>;

static ON_CLICK: OnceLock<OnClick> = OnceLock::new();
static AVAILABLE: OnceLock<bool> = OnceLock::new();

/// Prepara los avisos (desde el hilo principal, con la app ya creada). Devuelve si hay.
pub fn init(on_click: impl Fn(usize) + Send + Sync + 'static) -> bool {
    *AVAILABLE.get_or_init(|| {
        let _ = ON_CLICK.set(Box::new(on_click));
        mac::init()
    })
}

pub fn available() -> bool {
    AVAILABLE.get().copied().unwrap_or(false)
}

/// Pide permiso para mostrar avisos (el sistema solo pregunta la primera vez).
pub fn request_permission() {
    static ASKED: OnceLock<()> = OnceLock::new();
    if available() && ASKED.set(()).is_ok() {
        mac::request_permission();
    }
}

/// Muestra un aviso del panel `pane`. Los de un mismo panel se agrupan.
pub fn send(pane: usize, title: &str, body: &str) {
    if available() {
        mac::send(pane, title, body);
    }
}

/// Quita del Centro de notificaciones los avisos del panel (ya lo estás viendo).
pub fn clear(pane: usize) {
    if available() {
        mac::clear(pane);
    }
}

/// Identificador de cada aviso: `midterm.<panel>.<número>`.
fn identifier(pane: usize, seq: u64) -> String {
    format!("midterm.{pane}.{seq}")
}

fn pane_of(identifier: &str) -> Option<usize> {
    identifier.strip_prefix("midterm.")?.split('.').next()?.parse().ok()
}

mod mac {
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    type Id = *mut c_void;
    type Sel = *const c_void;

    #[link(name = "UserNotifications", kind = "framework")]
    extern "C" {}

    #[link(name = "Foundation", kind = "framework")]
    extern "C" {}

    extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Sel;
        fn objc_msgSend();
        fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
        fn objc_registerClassPair(cls: Id);
        fn class_addMethod(cls: Id, sel: Sel, imp: *const c_void, types: *const c_char) -> bool;
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
        static _NSConcreteGlobalBlock: [usize; 0];
    }

    /// Cabecera de un bloque de Objective‑C (ABI de libclosure).
    #[repr(C)]
    struct Block {
        isa: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: *const c_void,
        descriptor: *const Descriptor,
    }

    #[repr(C)]
    struct Descriptor {
        reserved: usize,
        size: usize,
    }

    const BLOCK_IS_GLOBAL: i32 = 1 << 28;

    /// Avisos mostrados de cada panel, para poder quitarlos.
    static SHOWN: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn sel(name: &str) -> Sel {
        let c = CString::new(name).unwrap();
        unsafe { sel_registerName(c.as_ptr()) }
    }

    fn class(name: &str) -> Id {
        let c = CString::new(name).unwrap();
        unsafe { objc_getClass(c.as_ptr()) }
    }

    unsafe fn send0(obj: Id, name: &str) -> Id {
        let f: extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const c_void);
        f(obj, sel(name))
    }

    unsafe fn send1(obj: Id, name: &str, a: Id) -> Id {
        let f: extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(objc_msgSend as *const c_void);
        f(obj, sel(name), a)
    }

    unsafe fn send2(obj: Id, name: &str, a: Id, b: Id) -> Id {
        let f: extern "C" fn(Id, Sel, Id, Id) -> Id = std::mem::transmute(objc_msgSend as *const c_void);
        f(obj, sel(name), a, b)
    }

    unsafe fn send3(obj: Id, name: &str, a: Id, b: Id, c: Id) -> Id {
        let f: extern "C" fn(Id, Sel, Id, Id, Id) -> Id = std::mem::transmute(objc_msgSend as *const c_void);
        f(obj, sel(name), a, b, c)
    }

    unsafe fn nsstring(s: &str) -> Id {
        let c = CString::new(s.replace('\0', "")).unwrap_or_default();
        let f: extern "C" fn(Id, Sel, *const c_char) -> Id = std::mem::transmute(objc_msgSend as *const c_void);
        f(class("NSString"), sel("stringWithUTF8String:"), c.as_ptr())
    }

    unsafe fn rust_string(s: Id) -> Option<String> {
        if s.is_null() {
            return None;
        }
        let f: extern "C" fn(Id, Sel) -> *const c_char = std::mem::transmute(objc_msgSend as *const c_void);
        let p = f(s, sel("UTF8String"));
        (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
    }

    unsafe fn center() -> Id {
        send0(class("UNUserNotificationCenter"), "currentNotificationCenter")
    }

    /// Un bloque global que vive para siempre (el runtime no lo copia ni lo libera).
    fn global_block(invoke: *const c_void) -> *const Block {
        let descriptor = Box::leak(Box::new(Descriptor { reserved: 0, size: std::mem::size_of::<Block>() }));
        let isa = std::ptr::addr_of!(_NSConcreteGlobalBlock) as *const c_void;
        Box::leak(Box::new(Block { isa, flags: BLOCK_IS_GLOBAL, reserved: 0, invoke, descriptor }))
    }

    /// `userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:`
    extern "C" fn did_receive(_this: Id, _cmd: Sel, _center: Id, response: Id, handler: *mut Block) {
        unsafe {
            let request = send0(send0(response, "notification"), "request");
            if let Some(pane) = rust_string(send0(request, "identifier")).as_deref().and_then(super::pane_of) {
                if let Some(cb) = super::ON_CLICK.get() {
                    cb(pane);
                }
            }
            if !handler.is_null() {
                let call: extern "C" fn(*mut Block) = std::mem::transmute((*handler).invoke);
                call(handler);
            }
        }
    }

    /// Respuesta a la petición de permiso: no hace falta nada.
    extern "C" fn authorized(_block: *mut Block, _granted: u8, _error: Id) {}

    pub(super) fn init() -> bool {
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let bundle = send0(class("NSBundle"), "mainBundle");
            let ok = !bundle.is_null()
                && !send0(bundle, "bundleIdentifier").is_null()
                && !class("UNUserNotificationCenter").is_null();
            if ok {
                let name = CString::new("MidtermNotificationDelegate").unwrap();
                let mut cls = objc_allocateClassPair(class("NSObject"), name.as_ptr(), 0);
                if cls.is_null() {
                    cls = class("MidtermNotificationDelegate");
                } else {
                    let types = CString::new("v@:@@@?").unwrap();
                    class_addMethod(
                        cls,
                        sel("userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:"),
                        did_receive as *const c_void,
                        types.as_ptr(),
                    );
                    objc_registerClassPair(cls);
                }
                // El centro guarda el delegado como referencia débil: este no se suelta nunca.
                let delegate = send0(send0(cls, "alloc"), "init");
                send1(center(), "setDelegate:", delegate);
            }
            objc_autoreleasePoolPop(pool);
            ok
        }
    }

    pub(super) fn request_permission() {
        unsafe {
            let pool = objc_autoreleasePoolPush();
            // UNAuthorizationOptionSound | UNAuthorizationOptionAlert
            let options: usize = 2 | 4;
            let block = global_block(authorized as *const c_void);
            let f: extern "C" fn(Id, Sel, usize, *const Block) = std::mem::transmute(objc_msgSend as *const c_void);
            f(center(), sel("requestAuthorizationWithOptions:completionHandler:"), options, block);
            objc_autoreleasePoolPop(pool);
        }
    }

    pub(super) fn send(pane: usize, title: &str, body: &str) {
        let id = super::identifier(pane, SEQ.fetch_add(1, Ordering::Relaxed));
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let content = send0(send0(class("UNMutableNotificationContent"), "alloc"), "init");
            send1(content, "setTitle:", nsstring(title));
            send1(content, "setBody:", nsstring(body));
            send1(content, "setThreadIdentifier:", nsstring(&format!("midterm.{pane}")));
            send1(content, "setSound:", send0(class("UNNotificationSound"), "defaultSound"));
            let request = send3(
                class("UNNotificationRequest"),
                "requestWithIdentifier:content:trigger:",
                nsstring(&id),
                content,
                std::ptr::null_mut(),
            );
            send2(center(), "addNotificationRequest:withCompletionHandler:", request, std::ptr::null_mut());
            send0(content, "release");
            objc_autoreleasePoolPop(pool);
        }
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        shown.push((pane, id));
        // Solo importan los recientes: el Centro de notificaciones ya agrupa y caduca los viejos.
        let excess = shown.len().saturating_sub(64);
        shown.drain(..excess);
    }

    pub(super) fn clear(pane: usize) {
        let ids: Vec<String> = {
            let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
            let ids = shown.iter().filter(|(p, _)| *p == pane).map(|(_, id)| id.clone()).collect();
            shown.retain(|(p, _)| *p != pane);
            ids
        };
        if ids.is_empty() {
            return;
        }
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let objs: Vec<Id> = ids.iter().map(|s| nsstring(s)).collect();
            let f: extern "C" fn(Id, Sel, *const Id, usize) -> Id = std::mem::transmute(objc_msgSend as *const c_void);
            let array = f(class("NSArray"), sel("arrayWithObjects:count:"), objs.as_ptr(), objs.len());
            send1(center(), "removeDeliveredNotificationsWithIdentifiers:", array);
            objc_autoreleasePoolPop(pool);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_carry_the_pane() {
        assert_eq!(pane_of(&identifier(42, 7)), Some(42));
        assert_eq!(pane_of("other.1.2"), None);
        assert_eq!(pane_of("midterm.x.2"), None);
    }

    #[test]
    fn nothing_happens_without_a_bundle() {
        // `cargo test` no corre dentro de un .app: no hay avisos y no pasa nada al pedirlos.
        assert!(!init(|_| {}));
        send(1, "a", "b");
        clear(1);
    }
}
