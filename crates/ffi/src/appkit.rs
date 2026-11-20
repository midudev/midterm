//! AppKit: lo que `objc2-app-kit` no ofrece como seguro.

use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{NSColor, NSColorSpace, NSView, NSWindow};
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

/// La vista que contiene a `view`.
pub fn superview(view: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: `NSView` solo se puede tener en el hilo principal, donde AppKit lee la jerarquía;
    // la vista que devuelve se retiene.
    unsafe { view.superview() }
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
