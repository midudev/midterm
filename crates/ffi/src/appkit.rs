//! AppKit: wrappers for APIs that `objc2-app-kit` does not expose as safe.

use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{msg_send, sel, ClassType, MainThreadMarker};
use objc2_app_kit::{NSColor, NSColorSpace, NSOpenPanel, NSView, NSWindow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The `NSView` of a winit window (where midterm renders). Returns `None` off the main thread,
/// the only thread where it may be accessed.
pub fn view(window: &impl HasWindowHandle) -> Option<Retained<NSView>> {
    MainThreadMarker::new()?;
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return None };
    // SAFETY: raw-window-handle guarantees `ns_view` is a live `NSView` for the lifetime of the
    // `handle` borrow, and it is retained before dropping the borrow. We are on the main thread.
    unsafe { Retained::retain(h.ns_view.as_ptr().cast::<NSView>()) }
}

/// A new `NSOpenPanel`, or `None` if AppKit cannot create it. The dialog lives in a separate
/// service (`openAndSavePanelService`), and if the connection fails, `+openPanel` returns nil and
/// logs "Unable to display open panel". The `objc2-app-kit` binding declares it non-null and
/// panics on nil (with `panic = "abort"`, crashing the app immediately).
pub fn open_panel(_mtm: MainThreadMarker) -> Option<Retained<NSOpenPanel>> {
    // SAFETY: `+[NSOpenPanel openPanel]` takes no arguments and returns an autoreleased object
    // (or nil), which `Option<Retained<_>>` retains; `MainThreadMarker` ensures the main thread.
    unsafe { msg_send![NSOpenPanel::class(), openPanel] }
}

/// The parent view containing `view`.
pub fn superview(view: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: `NSView` can only exist on the main thread, where AppKit reads the view hierarchy;
    // the returned view is retained.
    unsafe { view.superview() }
}

/// Assigns the Core Animation layer of `view` without coupling `objc2-app-kit` to `objc2-quartz-core`.
pub fn set_layer(view: &NSView, layer: &objc2_quartz_core::CALayer) {
    // SAFETY: `setLayer:` takes a live `CALayer`; `&NSView` only exists on the main thread.
    unsafe {
        let _: () = msg_send![view, setLayer: layer];
    }
}

/// Zooms the window (or restores its size) on the next event-loop turn, via
/// `performSelector:withObject:afterDelay:` with `zoom:`.
pub fn zoom_later(window: &NSWindow) {
    let none: Option<&AnyObject> = None;
    // SAFETY: `zoom:` is an `NSWindow` method taking an object (nil); the window is ours and we
    // are on the main thread (we hold `&NSWindow`).
    unsafe {
        let _: () = msg_send![window, performSelector: sel!(zoom:), withObject: none, afterDelay: 0.0f64];
    }
}

/// Prevents clicking `view` (and other views of its class) from dragging the window by making
/// `mouseDownCanMoveWindow` always return `NO`.
pub fn keep_window_still(view: &NSView) {
    unsafe extern "C-unwind" fn no(_this: *mut AnyObject, _cmd: Sel) -> Bool {
        Bool::NO
    }
    let class = view.class();
    // SAFETY: the function matches `-(BOOL)mouseDownCanMoveWindow` ("B@:" on Apple Silicon) and
    // is valid for all instances of the class. Replacing a method on a class is safe on the main
    // thread, the only thread where an `&NSView` can exist.
    unsafe {
        let imp = std::mem::transmute::<unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool, Imp>(no);
        let class = (class as *const objc2::runtime::AnyClass).cast_mut();
        objc2::ffi::class_replaceMethod(class, sel!(mouseDownCanMoveWindow), imp, c"B@:".as_ptr());
    }
}

/// Color `rgba` (components in the space itself, 0..=1) in `space` if it is an RGB color space;
/// otherwise `None`.
pub fn color_in(space: &NSColorSpace, rgba: [f64; 4]) -> Option<Retained<NSColor>> {
    if space.numberOfColorComponents() != 3 {
        return None;
    }
    let comps = NonNull::from(&rgba).cast::<f64>();
    // SAFETY: an RGB color space has 3 color components plus alpha: 4 total, matching `rgba`.
    Some(unsafe { NSColor::colorWithColorSpace_components_count(space, comps, 4) })
}

/// While alive, prevents macOS from throttling the app with App Nap via an `NSProcessInfo`
/// user-initiated activity (`NSActivityUserInitiatedAllowingIdleSystemSleep`: the machine can
/// still sleep). When the app is occluded and not drawing, App Nap slows down its main loop and,
/// with it, WebKit's page rendering rate (`requestAnimationFrame` drops to ~4 fps).
pub struct Awake(Retained<AnyObject>);

impl Awake {
    pub fn new(reason: &str) -> Option<Awake> {
        let reason = objc2_foundation::NSString::from_str(reason);
        let options: u64 = 0x00FF_FFFF & !(1 << 20);
        // SAFETY: `+processInfo` takes no arguments and returns the shared instance;
        // `beginActivityWithOptions:reason:` takes an `NSActivityOptions` (u64) and a live `NSString`
        // and returns an autoreleased object (or nil), retained by `Option<Retained<_>>`.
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
        // SAFETY: `self.0` is the token returned by `beginActivityWithOptions:reason:`, still alive
        // and ended exactly once (here).
        unsafe {
            let info: Retained<AnyObject> = msg_send![objc2::class!(NSProcessInfo), processInfo];
            let _: () = msg_send![&*info, endActivity: &*self.0];
        }
    }
}
