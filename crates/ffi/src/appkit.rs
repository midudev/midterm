//! AppKit: lo que `objc2-app-kit` no ofrece como seguro.

use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{msg_send, sel, ClassType, MainThreadMarker};
use objc2_app_kit::{NSColor, NSColorSpace, NSOpenPanel, NSView, NSWindow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// La `NSView` de una ventana de winit (en la que pinta midterm). `None` fuera del hilo
/// principal, el único en el que se puede tocar.
pub fn view(window: &impl HasWindowHandle) -> Option<Retained<NSView>> {
    MainThreadMarker::new()?;
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return None };
    // SAFETY: raw-window-handle garantiza que `ns_view` es una NSView viva mientras dura el
    // préstamo de `handle`, y se retiene antes de soltarlo. Estamos en el hilo principal.
    unsafe { Retained::retain(h.ns_view.as_ptr().cast::<NSView>()) }
}

/// Un `NSOpenPanel` nuevo, o `None` si AppKit no puede crearlo. El diálogo vive en un servicio
/// aparte (`openAndSavePanelService`) y, si la conexión con él falla, `+openPanel` devuelve nil y
/// lo deja dicho en el log («Unable to display open panel»). La versión de `objc2-app-kit` lo
/// declara no nulo y con nil hace `panic` (con `panic = "abort"`, la app se cierra de golpe).
pub fn open_panel(_mtm: MainThreadMarker) -> Option<Retained<NSOpenPanel>> {
    // SAFETY: `+[NSOpenPanel openPanel]` no recibe argumentos y devuelve un objeto autoliberado
    // (o nil), que `Option<Retained<_>>` retiene; `MainThreadMarker` asegura el hilo principal.
    unsafe { msg_send![NSOpenPanel::class(), openPanel] }
}

/// La vista que contiene a `view`.
pub fn superview(view: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: `NSView` solo se puede tener en el hilo principal, donde AppKit lee la jerarquía;
    // la vista que devuelve se retiene.
    unsafe { view.superview() }
}

/// Asigna la capa Core Animation de `view` sin acoplar `objc2-app-kit` a `objc2-quartz-core`.
pub fn set_layer(view: &NSView, layer: &objc2_quartz_core::CALayer) {
    // SAFETY: `setLayer:` recibe una `CALayer` viva; `&NSView` solo existe en el hilo principal.
    unsafe {
        let _: () = msg_send![view, setLayer: layer];
    }
}

/// Amplía la ventana (o la devuelve a su tamaño) en la siguiente vuelta del bucle de eventos,
/// como `performSelector:withObject:afterDelay:` con `zoom:`.
pub fn zoom_later(window: &NSWindow) {
    let none: Option<&AnyObject> = None;
    // SAFETY: `zoom:` es un método de NSWindow que recibe un objeto (nil); la ventana es nuestra
    // y estamos en el hilo principal (hay un `&NSWindow`).
    unsafe {
        let _: () = msg_send![window, performSelector: sel!(zoom:), withObject: none, afterDelay: 0.0f64];
    }
}

/// Que un clic en `view` (y en las demás vistas de su clase) no mueva la ventana: su
/// `mouseDownCanMoveWindow` pasa a responder siempre que no.
pub fn keep_window_still(view: &NSView) {
    unsafe extern "C-unwind" fn no(_this: *mut AnyObject, _cmd: Sel) -> Bool {
        Bool::NO
    }
    let class = view.class();
    // SAFETY: la función tiene la firma de `-(BOOL)mouseDownCanMoveWindow` ("B@:" en Apple
    // Silicon) y vale para todas las vistas de la clase. Cambiar un método de una clase es
    // seguro en el hilo principal, el único en el que hay un `&NSView`.
    unsafe {
        let imp = std::mem::transmute::<unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool, Imp>(no);
        let class = (class as *const objc2::runtime::AnyClass).cast_mut();
        objc2::ffi::class_replaceMethod(class, sel!(mouseDownCanMoveWindow), imp, c"B@:".as_ptr());
    }
}

/// El color `rgba` (componentes del propio espacio, de 0 a 1) en el espacio de color `space`, si
/// es uno RGB. Si no, `None`.
pub fn color_in(space: &NSColorSpace, rgba: [f64; 4]) -> Option<Retained<NSColor>> {
    if space.numberOfColorComponents() != 3 {
        return None;
    }
    let comps = NonNull::from(&rgba).cast::<f64>();
    // SAFETY: un espacio RGB lleva tres componentes y el alfa: cuatro, los de `rgba`.
    Some(unsafe { NSColor::colorWithColorSpace_components_count(space, comps, 4) })
}

/// Mientras vive, macOS no frena la app con App Nap: una actividad «iniciada por el usuario» de
/// `NSProcessInfo` (`NSActivityUserInitiatedAllowingIdleSystemSleep`: el equipo sí puede dormir).
/// Con la app detrás de otra y sin pintar, App Nap retrasa su bucle principal y, con él, el ritmo
/// al que WebKit pinta sus páginas (`requestAnimationFrame` baja a ~4 fps).
pub struct Awake(Retained<AnyObject>);

impl Awake {
    pub fn new(reason: &str) -> Option<Awake> {
        let reason = objc2_foundation::NSString::from_str(reason);
        let options: u64 = 0x00FF_FFFF & !(1 << 20);
        // SAFETY: `+processInfo` no recibe argumentos y devuelve el objeto compartido;
        // `beginActivityWithOptions:reason:` recibe un `NSActivityOptions` (u64) y un NSString vivo y
        // devuelve un objeto autoliberado (o nil), que `Option<Retained<_>>` retiene.
        unsafe {
            let info: Retained<AnyObject> = msg_send![objc2::class!(NSProcessInfo), processInfo];
            let token: Option<Retained<AnyObject>> =
                msg_send![&*info, beginActivityWithOptions: options, reason: &*reason];
            token.map(Awake)
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: `self.0` es el objeto que devolvió `beginActivityWithOptions:reason:`, vivo y
        // terminado una sola vez (aquí).
        unsafe {
            let info: Retained<AnyObject> = msg_send![objc2::class!(NSProcessInfo), processInfo];
            let _: () = msg_send![&*info, endActivity: &*self.0];
        }
    }
}
