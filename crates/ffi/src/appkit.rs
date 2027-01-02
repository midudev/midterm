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

extern "C" {
    fn NSBeep();
}

/// Plays the system alert sound.
pub fn beep() {
    // SAFETY: `NSBeep` is a standard AppKit C function with no arguments.
    unsafe { NSBeep() };
}

/// Positions `ns_window` flush at the top edge of the active screen at `height_frac` of its visible
/// height (Quake/dropdown mode) and toggles between frontmost and hidden.
pub fn toggle_quake_window(ns_window: &NSWindow, height_frac: f32) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    if app.isActive() && ns_window.isVisible() && !ns_window.isMiniaturized() {
        app.hide(None);
        return;
    }
    // Position across the top of the current screen's visible frame (below the menu bar).
    // SAFETY: `NSScreen.mainScreen` and `visibleFrame` are standard AppKit main-thread queries.
    unsafe {
        let screen: Option<Retained<AnyObject>> = msg_send![objc2::class!(NSScreen), mainScreen];
        if let Some(screen) = screen {
            let vf: NSRect = msg_send![&*screen, visibleFrame];
            let h = (vf.size.height * (height_frac.clamp(0.2, 0.95) as f64)).round();
            let frame = NSRect {
                origin: NSPoint { x: vf.origin.x, y: vf.origin.y + vf.size.height - h },
                size: NSSize { width: vf.size.width, height: h },
            };
            ns_window.setFrame_display(frame, true);
        }
    }
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    ns_window.makeKeyAndOrderFront(None);
}

// ── Global Hotkey (Carbon HIToolbox, no Accessibility permission required) ──

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> *mut std::ffi::c_void;
    fn InstallEventHandler(
        target: *mut std::ffi::c_void,
        handler: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, *mut std::ffi::c_void) -> i32,
        num_types: u32,
        list: *const EventTypeSpec,
        user_data: *mut std::ffi::c_void,
        out_ref: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        keycode: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: *mut std::ffi::c_void,
        options: u32,
        out_ref: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: *mut std::ffi::c_void) -> i32;
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

static HOTKEY_CB: std::sync::Mutex<Option<Box<dyn Fn() + Send + 'static>>> = std::sync::Mutex::new(None);
static HOTKEY_HANDLER_INSTALLED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

extern "C" fn hotkey_handler(
    _next: *mut std::ffi::c_void,
    _event: *mut std::ffi::c_void,
    _user: *mut std::ffi::c_void,
) -> i32 {
    if let Ok(guard) = HOTKEY_CB.lock() {
        if let Some(cb) = guard.as_ref() {
            cb();
        }
    }
    0
}

/// Active global hotkey registration; unregisters automatically when dropped.
pub struct GlobalHotKey {
    handle: *mut std::ffi::c_void,
}

impl GlobalHotKey {
    /// Registers a system-wide macOS hotkey using Carbon virtual keycode and modifier mask
    /// (`cmdKey=256, shiftKey=512, optionKey=2048, controlKey=4096`).
    pub fn register(keycode: u32, modifiers: u32, on_press: impl Fn() + Send + 'static) -> Option<Self> {
        // kEventClassKeyboard = 'keyb', kEventHotKeyPressed = 5
        const KEYB: u32 = u32::from_be_bytes(*b"keyb");
        const PRESSED: u32 = 5;
        const SIG: u32 = u32::from_be_bytes(*b"MTRM");

        if let Ok(mut cb) = HOTKEY_CB.lock() {
            *cb = Some(Box::new(on_press));
        }
        // SAFETY: `GetApplicationEventTarget`, `InstallEventHandler`, and `RegisterEventHotKey`
        // are standard Carbon HIToolbox functions called on the main thread.
        unsafe {
            let target = GetApplicationEventTarget();
            HOTKEY_HANDLER_INSTALLED.get_or_init(|| {
                let spec = EventTypeSpec { event_class: KEYB, event_kind: PRESSED };
                let mut handler_ref: *mut std::ffi::c_void = std::ptr::null_mut();
                let _ = InstallEventHandler(target, hotkey_handler, 1, &spec, std::ptr::null_mut(), &mut handler_ref);
            });
            let mut handle: *mut std::ffi::c_void = std::ptr::null_mut();
            let id = EventHotKeyId { signature: SIG, id: 1 };
            let status = RegisterEventHotKey(keycode, modifiers, id, target, 0, &mut handle);
            if status == 0 && !handle.is_null() {
                Some(Self { handle })
            } else {
                None
            }
        }
    }
}

impl Drop for GlobalHotKey {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` was returned by `RegisterEventHotKey` and is unregistered once.
            unsafe {
                let _ = UnregisterEventHotKey(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}
