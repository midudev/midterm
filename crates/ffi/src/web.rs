//! WebKit: the browser view (`WKWebView`) and the required classes, created at runtime
//! (`objc2-web-kit` marks all its methods as `unsafe`):
//!
//! - `MidtermWebView`, a `WKWebView` subclass that forwards shortcuts not meant for the page back
//!   to the window view (decided by `set_key_filter`) and keeps reporting modifier keys and mouse
//!   movement while the page has focus.
//! - `MidtermWebDelegate`, navigation and UI delegate for all views, which also observes (KVO) the
//!   title, URL, and loading state, and receives console messages.
//!
//! Their methods are `extern "C-unwind"`: they call into WebKit and AppKit, which may throw an
//! Objective-C exception.
//!
//! Events occurring in a view are delivered as `Event` to the handler set via `set_handler`,
//! identified by `View::id`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use block2::{DynBlock, RcBlock};
use objc2::rc::{Allocated, Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel, MainThreadMarker};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSProcessInfo, NSRange, NSRect, NSSize, NSString};

/// Events occurring in a view.
#[derive(Debug)]
pub enum Event {
    /// Started loading another page.
    Started,
    /// The new page has started arriving (with its URL).
    Committed(Option<String>),
    /// Title, URL, loading state, or progress changed, or loading finished.
    Changed,
    /// Failed to load: error code and message.
    Failed { code: isize, text: String },
    /// The page's web content process crashed repeatedly in a row: stop auto-reloading.
    Crashed,
    /// The page wants to open another window (`target="_blank"`, `window.open`) with this URL.
    Popup(String),
    /// A message from the page to the console handler (text).
    Console(String),
    /// A message from the visual picker ("Point & Ask") from the isolated world (`defaultClientWorld`).
    Picker(String),
    /// The page took focus (clicked inside it).
    Focused,
}

/// Name of the isolated handler for the visual picker (inaccessible to page scripts).
const PICKER_HANDLER: &str = "midtermPicker";

/// `WKWebView` properties observed via KVO.
const OBSERVED: [&str; 6] = ["title", "URL", "loading", "estimatedProgress", "canGoBack", "canGoForward"];

type Handler = Rc<dyn Fn(usize, Event)>;
/// Modifiers (`NSEventModifierFlags`), key code, and characters ignoring modifiers: whether the
/// key belongs to midterm even while the page has focus.
type KeyFilter = fn(usize, u16, &str) -> bool;

static KEYS: OnceLock<KeyFilter> = OnceLock::new();

#[derive(Default)]
struct NavState {
    /// Last main-frame request seen in `decidePolicyForNavigationAction:` (to preserve method and
    /// headers when rewriting a local response with `upgrade-insecure-requests`).
    last_request: Option<Retained<AnyObject>>,
    /// Current generation: incremented on navigation change, stop, or view drop to discard any
    /// in-flight rewrite.
    gen: u64,
    /// An in-flight fetch is rewriting the local CSP (keeps `View::loading()` returning true).
    rewriting: bool,
    /// In-flight `NSURLSessionDataTask` for the rewrite.
    task: Option<Retained<AnyObject>>,
    /// URL that `decidePolicyForNavigationAction:` must let through once without intercepting
    /// (for example, a `Content-Disposition: attachment` download).
    bypass_once: Option<String>,
    /// The view has already painted a real document: until then `drawsBackground` stays off so
    /// WebKit does not flash white when opening the browser.
    painted: bool,
    /// Timestamps of recent web content process crashes (`may_reload`).
    crashes: VecDeque<Instant>,
    /// True if the last main-frame navigation came from another origin (to honor `SameSite=Strict`).
    last_cross_site: bool,
    /// Host of the last load requested by midterm (`View::load`), until WebKit asks about it:
    /// WebKit reports the currently open page as the source of that navigation.
    asked_host: Option<String>,
}

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    /// The shared delegate for all views (created with the first view).
    static DELEGATE: OnceCell<Option<Retained<AnyObject>>> = const { OnceCell::new() };
    /// Per-view navigation state (for rewriting local CSP without `upgrade-insecure-requests`).
    static NAV: RefCell<HashMap<usize, NavState>> = RefCell::new(HashMap::new());
    /// Local `(host, port)` origins known to send `upgrade-insecure-requests`: subsequent
    /// navigations are intercepted before WebKit opens the request, making a single request to the
    /// local server instead of two.
    static UIR_ORIGINS: RefCell<HashSet<(String, u16)>> = RefCell::new(HashSet::new());
    /// In-memory website data shared by the isolated views (see `isolated_store`).
    static ISOLATED: RefCell<Weak<AnyObject>> = RefCell::new(Weak::default());
    /// Ephemeral `NSURLSession` that delivers responses on the main thread.
    static LOCAL_SESSION: OnceCell<Option<Retained<AnyObject>>> = const { OnceCell::new() };
    /// Regions covering each view from above (see `View::set_holes`), in host-view points:
    /// those areas are masked out and do not receive mouse events.
    static HOLES: RefCell<HashMap<usize, Vec<NSRect>>> = RefCell::new(HashMap::new());
    /// The view midterm is currently focusing (`View::focus`), or 0.
    static FOCUSING: Cell<usize> = const { Cell::new(0) };
}

/// Sets the handler for view events. Called on the main thread while AppKit dispatches an event:
/// it should only enqueue work.
pub fn set_handler(f: impl Fn(usize, Event) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Rc::new(f)));
}

/// Sets which keys belong to midterm even while the page has focus. Only the first call takes effect.
pub fn set_key_filter(f: KeyFilter) {
    let _ = KEYS.set(f);
}

fn emit(view: *const AnyObject, ev: Event) {
    let h = HANDLER.with(|h| h.borrow().clone());
    if let Some(h) = h {
        h(view as usize, ev);
    }
}

/// Loads WebKit (once) and returns `WKWebView`.
fn wk() -> Option<&'static AnyClass> {
    static WK: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *WK.get_or_init(|| {
        // SAFETY: loading a system framework; its initializers are the same as any app linking it.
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
        // SAFETY: signatures match NSResponder (`-(BOOL)performKeyEquivalent:(NSEvent *)`…).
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
                    // SAFETY: signatures match WKNavigationDelegate, WKUIDelegate,
                    // WKScriptMessageHandler, and `observeValueForKeyPath:ofObject:change:context:`.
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
            // SAFETY: `new` on an NSObject subclass with nothing to initialize.
            let obj: Retained<AnyObject> = unsafe { msg_send![cls, new] };
            Some(obj)
        })
        .clone()
    })
}

// ───────────────────────── MidtermWebView ─────────────────────────

/// Whether the view (or a descendant inside it) has keyboard focus in its window.
///
/// # Safety
/// `view` is a live NSView and this runs on the main thread.
unsafe fn has_focus(view: &AnyObject) -> bool {
    // SAFETY: guaranteed by the caller's safety contract.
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

/// The host window view containing the browser view.
///
/// # Safety
/// Same as `has_focus`.
unsafe fn host(view: &AnyObject) -> Option<&AnyObject> {
    // SAFETY: guaranteed by the caller's safety contract.
    let sup: *mut AnyObject = unsafe { msg_send![view, superview] };
    // SAFETY: if non-null, the superview stays alive while `view` is in it.
    unsafe { sup.as_ref() }
}

/// Whether the key belongs to midterm (according to `set_key_filter`).
///
/// # Safety
/// `event` is a keyboard NSEvent.
unsafe fn event_for_midterm(event: &AnyObject) -> bool {
    let Some(filter) = KEYS.get() else { return false };
    // SAFETY: keyboard NSEvent properties.
    let (flags, code, chars): (usize, u16, *mut NSString) = unsafe {
        (msg_send![event, modifierFlags], msg_send![event, keyCode], msg_send![event, charactersIgnoringModifiers])
    };
    // SAFETY: if non-null, a live string for the duration of the event.
    let chars = unsafe { chars.as_ref() }.map(|s| s.to_string()).unwrap_or_default();
    filter(flags, code, &chars)
}

extern "C-unwind" fn perform_key_equivalent(this: &AnyObject, _: Sel, event: *mut AnyObject) -> Bool {
    // SAFETY: AppKit calls this on the main thread with a keyboard NSEvent; the superclass exists
    // (this class is only created if WebKit was loaded).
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
    // SAFETY: same as `perform_key_equivalent`.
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

/// What the system says a key does (`moveLeft:`, `insertNewline:`…). Unbound keys like ⌘C arrive
/// as `noop:`: WebKit forwards it to the next view to see if anyone handles it, and winit's view
/// accepts any command without doing anything. WebKit treated the key as handled and did not
/// forward it back, so the menu (Copy, Paste…) never saw it.
extern "C-unwind" fn do_command(this: &AnyObject, _: Sel, command: Sel) {
    if command == sel!(noop:) {
        return;
    }
    // SAFETY: same as `perform_key_equivalent`.
    unsafe {
        if let Some(sup) = wk() {
            let _: () = msg_send![super(this, sup), doCommandBySelector: command];
        }
    }
}

/// Also forward modifier changes to midterm: otherwise it would think ⌘ is still held after
/// releasing it while the page is focused (and clicking the terminal would open links).
extern "C-unwind" fn flags_changed(this: &AnyObject, _: Sel, event: *mut AnyObject) {
    // SAFETY: same as `perform_key_equivalent`.
    unsafe {
        if let Some(sup) = wk() {
            let _: () = msg_send![super(this, sup), flagsChanged: event];
        }
        if let (Some(h), false) = (host(this), event.is_null()) {
            let _: () = msg_send![h, flagsChanged: event];
        }
    }
}

/// While the page is focused, mouse moves only reach it (the first responder): midterm also needs
/// them for whatever is under the cursor in the rest of the window.
extern "C-unwind" fn mouse_moved(this: &AnyObject, _: Sel, event: *mut AnyObject) {
    // SAFETY: same as `perform_key_equivalent`.
    unsafe {
        // When the cursor is over an overlay covering it, the page should not see it (nor set its cursor).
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

/// Whether `p` (in host-view points) falls inside something covering `this`.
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

/// Overlays covering it do not belong to the page: clicks (and scroll) fall through to winit's view underneath.
extern "C-unwind" fn hit_test(this: &AnyObject, _: Sel, p: NSPoint) -> *mut AnyObject {
    if in_hole(this, p) {
        return std::ptr::null_mut();
    }
    // SAFETY: same as `perform_key_equivalent`; `hitTest:` receives the point in the superview's coordinates.
    unsafe {
        let Some(sup) = wk() else { return std::ptr::null_mut() };
        msg_send![super(this, sup), hitTest: p]
    }
}

/// Whether the mouse button currently being handled was pressed over the view (and not over an
/// overlay covering it).
///
/// # Safety
/// Same as `has_focus`.
unsafe fn pressed_on(view: &AnyObject) -> bool {
    // SAFETY: NSApplication, NSEvent, and NSView properties; `locationInWindow` is valid for mouse
    // events.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let event: *mut AnyObject = app.as_ref().map_or(std::ptr::null_mut(), |a| msg_send![a, currentEvent]);
        let Some(event) = event.as_ref() else { return false };
        // NSEventTypeLeftMouseDown, RightMouseDown, and OtherMouseDown.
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

/// The page only receives keyboard focus if midterm grants it (`View::focus`) or on a click inside
/// it. WebKit also requests focus when a script calls `focus()` or an element has `autofocus`,
/// which would steal terminal input into the page. `View::new` already suppresses this; this
/// covers WebKit versions without that API and any other path.
extern "C-unwind" fn become_first_responder(this: &AnyObject, _: Sel) -> Bool {
    let id = this as *const AnyObject as usize;
    // SAFETY: same as `perform_key_equivalent`.
    let ok: Bool = unsafe {
        if FOCUSING.get() != id && !pressed_on(this) {
            // If a view rejects first responder, AppKit falls back to the window and keystrokes
            // would be lost: return focus as soon as dispatch finishes.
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

/// After rejecting focus (`become_first_responder`): if the window ended up as first responder,
/// give it back to winit's view.
extern "C-unwind" fn return_focus(this: &AnyObject, _: Sel) {
    // SAFETY: same as `perform_key_equivalent`.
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
    // SAFETY: WebKit passes a live view on the main thread.
    let url = unsafe {
        view.as_ref().and_then(|v| {
            let u: *mut AnyObject = msg_send![v, URL];
            url_string(u.as_ref()?)
        })
    };
    if is_blank_url(url.as_deref()) {
        // SAFETY: WebKit passes a live view on the main thread.
        unsafe {
            if let Some(v) = view.as_ref() {
                hide_background(v);
            }
        }
    }
    emit(view, Event::Committed(url));
}

extern "C-unwind" fn nav_finished(_this: &AnyObject, _: Sel, view: *mut AnyObject, _nav: *mut AnyObject) {
    // SAFETY: WebKit passes a live view on the main thread.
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
    // SAFETY: WebKit passes a live NSError.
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

/// After `CRASH_MAX` crashes within `CRASH_SPAN`, the page stops auto-reloading.
const CRASH_SPAN: Duration = Duration::from_secs(60);
const CRASH_MAX: usize = 3;

/// Records a web content process crash and returns whether to reload.
fn may_reload(crashes: &mut VecDeque<Instant>, now: Instant) -> bool {
    while crashes.front().is_some_and(|t| now.saturating_duration_since(*t) >= CRASH_SPAN) {
        crashes.pop_front();
    }
    crashes.push_back(now);
    crashes.len() < CRASH_MAX
}

/// The page's web content process died (memory pressure, crash): reload it, just like Safari. If
/// it keeps happening repeatedly, stop trying: endless reloading would peg the CPU and crash again.
extern "C-unwind" fn content_terminated(_this: &AnyObject, _: Sel, view: *mut AnyObject) {
    let again = NAV.with(|nav| {
        let mut nav = nav.borrow_mut();
        may_reload(&mut nav.entry(view as usize).or_default().crashes, Instant::now())
    });
    // SAFETY: WebKit passes a live view on the main thread.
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

/// A load requested by midterm resets the crash counter.
fn forget_crashes(id: usize) {
    NAV.with(|nav| {
        if let Some(st) = nav.borrow_mut().get_mut(&id) {
            st.crashes.clear();
        }
    });
}

/// `target="_blank"` and `window.open`: do not open another view, emit the URL instead.
extern "C-unwind" fn create_web_view(
    _this: &AnyObject,
    _: Sel,
    view: *mut AnyObject,
    _config: *mut AnyObject,
    action: *mut AnyObject,
    _features: *mut AnyObject,
) -> *mut AnyObject {
    // SAFETY: WebKit passes a live WKNavigationAction.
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

/// A message from the page to the console handler or the isolated picker.
/// Only messages from the main frame are accepted (cross-origin iframes cannot poison the console
/// or spoof events).
extern "C-unwind" fn script_message(_this: &AnyObject, _: Sel, _ucc: *mut AnyObject, message: *mut AnyObject) {
    // SAFETY: WebKit passes a live WKScriptMessage on the main thread.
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
        // The text is supplied by the page, which can call the console handler directly.
        if let Some(Ok(body)) = body.as_ref().filter(|b| b.downcast_ref::<NSString>().is_some()).map(|b| script_text(b))
        {
            emit(view, if is_picker { Event::Picker(body) } else { Event::Console(body) });
        }
    }
}

/// Prevents `local_session` from following 3xx redirects to external origins or leaking headers
/// (`Cookie`, `Authorization`): returns `nil` so the 3xx response goes back to `fetch_and_load_clean`
/// and is delegated back to `WKWebView` natively.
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

// ───────────────────────── Local development (CSP and TLS) ─────────────────────────

/// Schemes allowed for navigations inside `WKWebView`. Blocks `file:`, `smb:`, `vscode:`, etc.
fn allowed_nav_scheme(scheme: &str) -> bool {
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "about" | "blob" | "data")
}

/// Navigation policy: rejects non-web schemes, records the main-frame request, and if the local
/// origin is already in `UIR_ORIGINS`, intercepts the request here to make a single fetch to the
/// local server instead of two.
extern "C-unwind" fn decide_nav_action(
    _this: &AnyObject,
    _: Sel,
    view: *mut AnyObject,
    action: *mut AnyObject,
    handler: &DynBlock<dyn Fn(isize)>,
) {
    // SAFETY: WebKit passes live objects on the main thread.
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
    // SAFETY: WebKit passes live objects on the main thread.
    let preempt: Option<Retained<AnyObject>> = unsafe {
        match (view.as_ref(), action.as_ref()) {
            (Some(v), Some(a)) => handle_nav_action(v, a),
            _ => None,
        }
    };
    if let Some(url) = preempt {
        // WKNavigationActionPolicyCancel = 0: prevent WebKit from making the first request.
        handler.call((0,));
        // SAFETY: `view` is live on the main thread and `url` is retained.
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

/// What we know about a main-frame navigation to determine where it came from.
struct Hop<'a> {
    /// Requested by midterm (address bar, an agent) or a reload.
    ours: bool,
    /// Server redirect: whether it was already cross-site and the redirecting host.
    redirect: Option<(bool, Option<&'a str>)>,
    /// Host of the requester: if absent, its origin is opaque (a `sandbox` iframe or `data:`).
    source: Option<&'a str>,
    target: Option<&'a str>,
}

/// The navigation comes from another site: omit `SameSite=Strict` cookies for the target.
fn comes_from_elsewhere(hop: &Hop) -> bool {
    let Some(target) = hop.target else { return false };
    let other = |host: Option<&str>| host.is_none_or(|h| !h.eq_ignore_ascii_case(target));
    match hop.redirect {
        Some((already, from)) => already || other(from),
        None => !hop.ours && other(hop.source),
    }
}

/// The host of a request.
///
/// # Safety
/// `req` is a live NSURLRequest.
unsafe fn request_host(req: &AnyObject) -> Option<String> {
    // SAFETY: NSURLRequest and NSURL methods.
    unsafe {
        let url: *mut AnyObject = msg_send![req, URL];
        let host: *mut NSString = url.as_ref().map_or(std::ptr::null_mut(), |u| msg_send![u, host]);
        host.as_ref().map(|h| h.to_string().to_ascii_lowercase())
    }
}

/// Records the last main-frame request and decides whether to preempt (single request)
/// because the local origin is already in `UIR_ORIGINS`.
///
/// # Safety
/// `view` and `action` are live WebKit objects on the main thread.
unsafe fn handle_nav_action(view: &AnyObject, action: &AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: WKNavigationAction, WKFrameInfo, and NSURLRequest methods on the main thread.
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
        // WKNavigationTypeBackForward = 2: leave native history / bfcache untouched.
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
            // Same navigation handed back to WebKit: preserve its original cross-site status.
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
        // WKNavigationTypeReload = 3 is not a fragment jump even if the URL contains `#`.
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

/// WebKit applies the CSP `upgrade-insecure-requests` directive even to `http://localhost`
/// (unlike Chrome and Firefox; WebKit bug 250776), causing local scripts and assets to upgrade
/// to `https://` and fail. If a local-dev `http://` response carries that directive, we cancel
/// the response, record its origin in `UIR_ORIGINS` (so subsequent loads only make one request),
/// fetch cleanly, and load via `loadSimulatedRequest`.
extern "C-unwind" fn decide_nav_response(
    _this: &AnyObject,
    _: Sel,
    view: *mut AnyObject,
    nav_response: *mut AnyObject,
    handler: &DynBlock<dyn Fn(isize)>,
) {
    // SAFETY: WebKit passes live objects on the main thread.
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
        // SAFETY: `view` is live on the main thread and `url` is retained.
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

/// Opaque type for `SecTrustRef` (`^{__SecTrust=}` in Objective-C type encodings).
#[repr(C)]
struct SecTrust {
    _private: [u8; 0],
}

// SAFETY: matches the Objective-C encoding of `SecTrustRef` (`^{__SecTrust=}`).
unsafe impl objc2::encode::RefEncode for SecTrust {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("__SecTrust", &[]));
}

/// Opaque type for `CGPathRef` (`^{CGPath=}` in Objective-C type encodings).
#[repr(C)]
struct CGPath {
    _private: [u8; 0],
}

// SAFETY: matches the Objective-C encoding of `CGPathRef` (`^{CGPath=}`).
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

/// The box `size` (from 0,0) minus `holes` (with their corner radii). `None` if CoreGraphics
/// fails. Caller must release with `CGPathRelease`.
fn path_without(size: NSSize, holes: &[(NSRect, f64)]) -> Option<*const CGPath> {
    // SAFETY: CoreGraphics functions with paths created here and released when no longer used;
    // the radius does not exceed half the shorter side (otherwise `CGPathCreateWithRoundedRect` aborts).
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

/// In local development (`https://localhost`, `127.0.0.1`, `[::1]`), accepts self-signed
/// certificates; for all other domains, delegates to WebKit's standard verification.
extern "C-unwind" fn auth_challenge(
    _this: &AnyObject,
    _: Sel,
    _view: *mut AnyObject,
    challenge: *mut AnyObject,
    handler: &DynBlock<dyn Fn(isize, *mut AnyObject)>,
) {
    // SAFETY: WebKit passes a live NSURLAuthenticationChallenge on the main thread.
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

/// Checks whether the response is a local `http://` page with `upgrade-insecure-requests`
/// in the `Content-Security-Policy` header and can be reloaded cleanly without side effects.
/// On the common path (no CSP) this performs a single O(1) lookup via `valueForHTTPHeaderField:`.
///
/// # Safety
/// `view` and `nav_response` are live WebKit objects on the main thread.
unsafe fn should_rewrite_local_response(
    view: &AnyObject,
    nav_response: &AnyObject,
) -> Option<(Retained<AnyObject>, (String, u16))> {
    // SAFETY: WKWebView, WKNavigationResponse, and NSHTTPURLResponse methods.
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
        // Fast O(1) lookup before inspecting any other headers.
        let csp = http_header_value(resp, "Content-Security-Policy")?;
        if !csp_has_upgrade_insecure_requests(&csp) {
            return None;
        }
        if http_header_value(resp, "Content-Disposition")
            .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("attachment"))
        {
            return None;
        }
        // Only replay idempotent requests (GET/HEAD) so we never resubmit a POST.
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

/// Fetches `url` with `view`'s cookies, strips `upgrade-insecure-requests` from the
/// `Content-Security-Policy` header and any HTML `<meta>` CSP tags, and loads the result with
/// `loadSimulatedRequest:response:responseData:` (preserving origin, URL, cookies, and history).
/// If `from_action` is true, we came from `decidePolicyForNavigationAction:` (single request).
///
/// # Safety
/// `view` and `url` are live objects on the main thread.
unsafe fn rewrite_local_page(view: &AnyObject, url: &AnyObject, from_action: bool) {
    let Some(session) = local_session() else { return };
    // SAFETY: live objects on the main thread.
    let Some(view_ret) = (unsafe { Retained::retain(view as *const AnyObject as *mut AnyObject) }) else { return };
    let Some(url_ret) = (unsafe { Retained::retain(url as *const AnyObject as *mut AnyObject) }) else { return };
    let id = view as *const AnyObject as usize;

    let (gen, saved_headers, cross_site) = NAV.with(|nav| {
        let mut map = nav.borrow_mut();
        let st = map.entry(id).or_default();
        if let Some(old) = st.task.take() {
            // SAFETY: live NSURLSessionDataTask.
            unsafe {
                let _: () = msg_send![&*old, cancel];
            }
        }
        st.gen = st.gen.wrapping_add(1);
        st.rewriting = true;
        // SAFETY: saved request is live on the main thread.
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

    // SAFETY: `configuration.websiteDataStore.httpCookieStore.getAllCookies:` on the main thread.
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

/// Executes the clean fetch via `NSURLSession` and, upon returning on the main thread, calls
/// `loadSimulatedRequest:response:responseData:`.
///
/// # Safety
/// Live objects on the main thread.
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
    // SAFETY: constructing NSMutableURLRequest and NSURLSessionDataTask on the main thread.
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

            // If the server returned a 3xx redirect or the final URL is no longer a local HTTP
            // origin, hand navigation back to WebKit without altering CSP headers or following it here.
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

            // If we preempted a download (`Content-Disposition: attachment`), hand it back to WebKit.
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
            // If the server stopped sending `upgrade-insecure-requests`, forget the origin so
            // subsequent navigations load natively again.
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
                // `loadSimulatedRequest` passes through `decidePolicyForNavigationAction:` again:
                // marking the URL avoids intercepting our own simulated load.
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
            // SAFETY: public Foundation API on the main thread.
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
                // SAFETY: live NSURLSessionDataTask.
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

/// Returns `(lowercase_host, port)` if `url` is `http://` targeting a local dev host.
///
/// # Safety
/// `url` is a live NSURL.
unsafe fn local_http_origin(url: &AnyObject) -> Option<(String, u16)> {
    // SAFETY: NSURL `scheme`, `host`, and `port` properties.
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

/// True if `req` is an idempotent GET or HEAD request.
///
/// # Safety
/// `req` is a live NSURLRequest.
unsafe fn is_idempotent_request(req: &AnyObject) -> bool {
    // SAFETY: NSURLRequest `HTTPMethod` property.
    unsafe {
        let m: *mut NSString = msg_send![req, HTTPMethod];
        m.as_ref().is_none_or(|s| {
            let s = s.to_string();
            s.eq_ignore_ascii_case("GET") || s.eq_ignore_ascii_case("HEAD")
        })
    }
}

/// Reads an HTTP header case-insensitively in O(1) via `valueForHTTPHeaderField:`.
///
/// # Safety
/// `resp` is a live NSHTTPURLResponse.
unsafe fn http_header_value(resp: &AnyObject, name: &str) -> Option<String> {
    // SAFETY: `valueForHTTPHeaderField:` (macOS 10.15+) or fallback via `allHeaderFields`.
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

/// True if `target` is a `#fragment` jump within the same document `current`.
fn is_same_document_fragment(current: &str, target: &str) -> bool {
    let Some((t_base, _)) = target.split_once('#') else { return false };
    let c_base = current.split_once('#').map_or(current, |(b, _)| b);
    t_base == c_base
}

/// Reads string key/value pairs from an NSDictionary.
///
/// # Safety
/// `dict` is a live NSDictionary.
unsafe fn dict_entries(dict: &AnyObject) -> Vec<(String, String)> {
    // SAFETY: NSDictionary/NSArray `allKeys`, `count`, `objectAtIndex:`, and `objectForKey:`.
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

/// Builds the `Cookie` header for `url` by filtering `NSHTTPCookie` items in `cookies`.
///
/// # Safety
/// `cookies` is a live `NSArray<NSHTTPCookie>` and `url` is a live `NSURL`.
unsafe fn matching_cookie_header(cookies: &AnyObject, url: &AnyObject, cross_site: bool) -> Option<String> {
    // SAFETY: public NSArray, NSHTTPCookie, and NSURL API.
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

/// Loopback hosts on this machine (for accepting self-signed dev certificates).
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

/// Local development `http://` hosts where `upgrade-insecure-requests` should not apply.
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

/// Strips only the `upgrade-insecure-requests` directive from a `Content-Security-Policy` header
/// (which may contain multiple comma-separated policies), leaving the rest intact.
/// Returns `None` if no directives remain.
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

/// Strips `upgrade-insecure-requests` from any `<meta http-equiv="Content-Security-Policy" ...>`
/// tag in HTML. Returns `None` if the document is unchanged.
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

/// Attributes `(name, value_start, value_end)` within the `start..end` range of an HTML tag.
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

/// Text of an NSString (`None` if it is anything else).
///
/// # Safety
/// `obj` is a live object.
unsafe fn ns_string(obj: &AnyObject) -> Option<String> {
    // SAFETY: every object responds to `isKindOfClass:`; if it is an NSString, read it as such.
    unsafe {
        let is: bool = msg_send![obj, isKindOfClass: class!(NSString)];
        is.then(|| (*(obj as *const AnyObject).cast::<NSString>()).to_string())
    }
}

/// # Safety
/// `url` is a live NSURL.
unsafe fn url_string(url: &AnyObject) -> Option<String> {
    // SAFETY: `absoluteString` on an NSURL.
    unsafe {
        let s: *mut NSString = msg_send![url, absoluteString];
        s.as_ref().map(|s| s.to_string())
    }
}

/// `underPageBackgroundColor` of the view, in sRGB.
///
/// # Safety
/// `view` is a live `WKWebView` on the main thread.
unsafe fn set_under_page(view: &AnyObject, rgb: [f64; 3]) {
    // SAFETY: guaranteed by the caller; selector availability is checked first.
    unsafe {
        if responds(view, sel!(setUnderPageBackgroundColor:)) {
            let [r, g, b] = rgb.map(|v| v.clamp(0.0, 1.0));
            let color: *mut AnyObject =
                msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: 1.0f64];
            let _: () = msg_send![view, setUnderPageBackgroundColor: color];
        }
    }
}

/// `_setBackgroundColor:` of the view, in sRGB (the backing layer's background).
///
/// # Safety
/// `view` is a live `WKWebView` on the main thread.
unsafe fn set_background_color(view: &AnyObject, rgb: [f64; 3]) {
    // SAFETY: guaranteed by the caller; the private selector is checked first.
    unsafe {
        if responds(view, sel!(_setBackgroundColor:)) {
            let [r, g, b] = rgb.map(|v| v.clamp(0.0, 1.0));
            let color: *mut AnyObject =
                msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: 1.0f64];
            let _: () = msg_send![view, _setBackgroundColor: color];
        }
    }
}

/// `_setDrawsBackground:` of the view. Disabled while no real document has been painted so WebKit
/// does not show its default white canvas before the page loads.
///
/// # Safety
/// `view` is a live `WKWebView` on the main thread.
unsafe fn set_draws_background(view: &AnyObject, draws: bool) {
    // SAFETY: guaranteed by the caller; the private selector is checked first.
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

/// Disables `drawsBackground` and marks the view as unpainted (e.g. when navigating to
/// `about:blank` or after the web content process terminates).
///
/// # Safety
/// `view` is a live `WKWebView` on the main thread.
unsafe fn hide_background(view: &AnyObject) {
    let id = view as *const AnyObject as usize;
    NAV.with(|nav| {
        if let Some(st) = nav.borrow_mut().get_mut(&id) {
            st.painted = false;
        }
    });
    // SAFETY: guaranteed by the caller.
    unsafe { set_draws_background(view, false) };
}

/// Enables `drawsBackground` once WebKit has presented the first real page, so pages without
/// background CSS remain readable while opening the browser never flashes white.
///
/// # Safety
/// `view` is a live `WKWebView` on the main thread.
unsafe fn reveal_background(view: &AnyObject) {
    let id = view as *const AnyObject as usize;
    let gen = NAV.with(|nav| {
        let map = nav.borrow();
        let st = map.get(&id)?;
        (!st.painted && !st.rewriting).then_some(st.gen)
    });
    let Some(gen) = gen else { return };
    // SAFETY: `view` is a live `WKWebView` on the main thread.
    let url = unsafe {
        let u: *mut AnyObject = msg_send![view, URL];
        u.as_ref().and_then(|u| url_string(u))
    };
    if is_blank_url(url.as_deref()) {
        return;
    }
    // SAFETY: `view` is live on the main thread; the block retains it until the next frame.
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
        // SAFETY: `v` is retained and we are on the main thread.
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
        // SAFETY: `v` is a live `WKWebView` on the main thread.
        unsafe { set_draws_background(v, true) };
        emit(v, Event::Changed);
    };
    // SAFETY: `view_ret` is live on the main thread; the private selector is checked first.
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

/// A Core Animation transaction with implicit animations disabled for its lifetime. The page's
/// layer hangs off the Metal layer installed by winit and unmanaged by AppKit: without this,
/// adding or removing it fades over a quarter second (showing a ghost fade over the expanded panel).
struct Quiet;

impl Quiet {
    fn new() -> Quiet {
        // SAFETY: main thread (views never leave it); committed in `drop`.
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
        // SAFETY: closes the transaction opened in `new`, on the same thread.
        unsafe {
            let _: () = msg_send![class!(CATransaction), commit];
        }
    }
}

/// # Safety
/// `obj` is a live object.
unsafe fn responds(obj: &AnyObject, sel: Sel) -> bool {
    // SAFETY: every object responds to `respondsToSelector:`.
    unsafe { msg_send![obj, respondsToSelector: sel] }
}

// ───────────────────────── View ─────────────────────────

/// A WebKit view (`MidtermWebView`). Main-thread only. Dropping it stops observing and removes it
/// from the window.
pub struct View {
    view: Retained<AnyObject>,
    /// Name of the console message handler (see `View::new`).
    console: String,
}

/// Installed Safari version (`27.2`), so the User-Agent matches Safari and stays up to date.
/// Read once. Without Safari, falls back to macOS version: since macOS 26 they share the same number.
fn safari_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        // SAFETY: public Foundation API with matching signatures; the value is checked to be an
        // `NSString` before reading.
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

/// Website data for isolated views, like a private window: nothing is read from or written to disk,
/// and it is shared so a login works across panes. Only the views retain it, so closing the last one
/// forgets everything. Main thread only.
fn isolated_store() -> Option<Retained<AnyObject>> {
    MainThreadMarker::new()?;
    let cls = AnyClass::get(c"WKWebsiteDataStore")?;
    ISOLATED.with(|slot| {
        let live = slot.borrow().load();
        live.or_else(|| {
            // SAFETY: public class method with no arguments, returning an autoreleased object.
            let store: Option<Retained<AnyObject>> = unsafe { msg_send![cls, nonPersistentDataStore] };
            *slot.borrow_mut() = store.as_ref().map(Weak::from_retained).unwrap_or_default();
            store
        })
    })
}

impl View {
    /// Creates a new view, not yet attached to any window. `bg`: sRGB color shown beyond the page
    /// bounds. `script` is injected at the start of every main-frame document, and anything sent
    /// to the `console` handler (`webkit.messageHandlers.<console>.postMessage`) arrives as
    /// `Event::Console`. `isolated`: without the cookies and logins saved on disk (see
    /// `isolated_store`). Returns `None` off the main thread or if WebKit cannot be loaded.
    pub fn new(bg: [f64; 3], script: &str, console: &str, isolated: bool) -> Option<View> {
        MainThreadMarker::new()?;
        // If it cannot be isolated, no view: never fall back to the saved logins.
        let store = if isolated { Some(isolated_store()?) } else { None };
        let cls = web_class()?;
        let delegate = delegate()?;
        let config_cls = AnyClass::get(c"WKWebViewConfiguration")?;
        // SAFETY: WebKit and AppKit messages on the main thread with live objects and public API
        // signatures (version-dependent selectors are checked first).
        let view = unsafe {
            let config: Retained<AnyObject> = msg_send![config_cls, new];
            // Configure before `initWithFrame:configuration:` because WebKit copies `config`.
            // Appending `Version/… Safari/…` to the User-Agent avoids CDNs and proxies rejecting
            // images or failing format negotiation (WebP/AVIF) for a WKWebView without Safari.
            if responds(&config, sel!(setApplicationNameForUserAgent:)) {
                let ua = NSString::from_str(&format!("Version/{} Safari/605.1.15", safari_version()));
                let _: () = msg_send![&*config, setApplicationNameForUserAgent: &*ua];
            }
            if let Some(store) = &store {
                let _: () = msg_send![&*config, setWebsiteDataStore: &**store];
            }
            // Do not force HTTPS on local servers or HTTP development resources.
            if responds(&config, sel!(setUpgradeKnownHostsToHTTPS:)) {
                let _: () = msg_send![&*config, setUpgradeKnownHostsToHTTPS: false];
            }
            // Like Safari: allow `window.open` only on a user gesture. By default an app lets the
            // page (and its iframes) open windows whenever it wants.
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
            // Prevent scripts from stealing keyboard focus via `focus()` or `autofocus`: the active
            // element still changes inside the page, but the view does not ask the window for focus.
            // Private API; without it `become_first_responder` covers us.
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

    /// View identifier: the same ID delivered with its `Event`s.
    pub fn id(&self) -> usize {
        &*self.view as *const AnyObject as usize
    }

    /// True once the view has presented its first real page (and is now drawing its background).
    pub fn painted(&self) -> bool {
        let id = self.id();
        NAV.with(|nav| nav.borrow().get(&id).is_some_and(|st| st.painted))
    }

    /// Position and size inside its superview, in points.
    pub fn set_frame(&self, [x, y, w, h]: [f64; 4]) {
        let r = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let _quiet = Quiet::new();
        // SAFETY: live view on the main thread (the view never leaves it).
        unsafe {
            let _: () = msg_send![&*self.view, setFrame: r];
        }
    }

    /// Opacity (0 to 1), for fading.
    pub fn set_alpha(&self, alpha: f64) {
        let _quiet = Quiet::new();
        // SAFETY: live view on the main thread (the view never leaves it).
        unsafe {
            let _: () = msg_send![&*self.view, setAlphaValue: alpha];
        }
    }

    /// Whether the view is currently inside `host`.
    pub fn is_in(&self, host: &NSView) -> bool {
        // SAFETY: live view on the main thread; pointer comparison only.
        let sup: *mut AnyObject = unsafe { msg_send![&*self.view, superview] };
        std::ptr::eq(sup.cast_const(), (host as *const NSView).cast::<AnyObject>())
    }

    /// Adds the view to `host` immediately without animation (see `Quiet`).
    pub fn add_to(&self, host: &NSView) {
        let _quiet = Quiet::new();
        // SAFETY: live views on the main thread.
        unsafe {
            let _: () = msg_send![host, addSubview: &*self.view];
        }
    }

    /// Removes the view from its superview immediately without animation (see `Quiet`).
    pub fn remove(&self) {
        let _quiet = Quiet::new();
        // SAFETY: live view on the main thread (`self.view` still retains it).
        unsafe {
            let _: () = msg_send![&*self.view, removeFromSuperview];
        }
    }

    /// Whether the view (or a descendant inside it) has keyboard focus in its window.
    pub fn focused(&self) -> bool {
        // SAFETY: live view on the main thread.
        unsafe { has_focus(&self.view) }
    }

    /// Overlays drawn on top of this view without being NSViews (rendered by Metal underneath all
    /// subviews): rectangles in host-view points with corner radii. Inside them the page is masked
    /// out (via layer mask) and ignores mouse events (`hitTest:`). Empty `holes` restores the full view.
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
        // SAFETY: live view and layer on the main thread; `setPath:` retains the path, which we
        // release here.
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
                // Rects arrive with y pointing down (winit's view is flipped). The mask is drawn
                // like a sublayer: flipped if its host layer is flipped (via ancestor layers,
                // `contentsAreFlipped`) or its own geometry is flipped, but not both.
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

    /// Gives keyboard focus to this view. This (or clicking inside it) is the only way the page
    /// receives focus: see `become_first_responder`.
    pub fn focus(&self) {
        FOCUSING.set(self.id());
        // SAFETY: live view and window on the main thread.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            if let Some(w) = window.as_ref() {
                let _: bool = msg_send![w, makeFirstResponder: &*self.view];
            }
        }
        FOCUSING.set(0);
    }

    /// Gives keyboard focus back to the host view.
    pub fn focus_host(&self) {
        // SAFETY: live views and window on the main thread.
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
        // SAFETY: live Foundation and WebKit objects on the main thread.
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

    /// Loads `html` as if it came from `base` (its origin: relative paths, `fetch`, and WebSocket
    /// target that server).
    pub fn load_html(&self, html: &str, base: &str) {
        cancel_rewrite(self.id());
        // SAFETY: live Foundation and WebKit objects on the main thread; `baseURL:` accepts nil.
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
        // SAFETY: live view on the main thread.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, reload];
        }
    }

    pub fn stop(&self) {
        cancel_rewrite(self.id());
        // SAFETY: live view on the main thread.
        unsafe {
            let _: () = msg_send![&*self.view, stopLoading];
        }
    }

    pub fn back(&self) {
        cancel_rewrite(self.id());
        // SAFETY: live view on the main thread.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, goBack];
        }
    }

    pub fn forward(&self) {
        cancel_rewrite(self.id());
        // SAFETY: live view on the main thread.
        unsafe {
            let _: *mut AnyObject = msg_send![&*self.view, goForward];
        }
    }

    pub fn title(&self) -> Option<String> {
        // SAFETY: live view on the main thread; title is an NSString (or nil).
        unsafe {
            let t: *mut NSString = msg_send![&*self.view, title];
            t.as_ref().map(|t| t.to_string())
        }
    }

    pub fn url(&self) -> Option<String> {
        // SAFETY: live view on the main thread.
        unsafe {
            let u: *mut AnyObject = msg_send![&*self.view, URL];
            url_string(u.as_ref()?)
        }
    }

    pub fn loading(&self) -> bool {
        // SAFETY: live view on the main thread.
        let wk_loading: bool = unsafe { msg_send![&*self.view, isLoading] };
        wk_loading || is_rewriting(self.id())
    }

    /// Load progress, from 0 to 1.
    pub fn progress(&self) -> f64 {
        // SAFETY: live view on the main thread.
        unsafe { msg_send![&*self.view, estimatedProgress] }
    }

    pub fn can_back(&self) -> bool {
        // SAFETY: live view on the main thread.
        unsafe { msg_send![&*self.view, canGoBack] }
    }

    pub fn can_forward(&self) -> bool {
        // SAFETY: live view on the main thread.
        unsafe { msg_send![&*self.view, canGoForward] }
    }

    /// Page zoom (1 = 100%).
    pub fn zoom(&self) -> f64 {
        // SAFETY: live view on the main thread (`pageZoom` requires macOS 11+).
        unsafe { msg_send![&*self.view, pageZoom] }
    }

    pub fn set_zoom(&self, z: f64) {
        // SAFETY: same as `zoom`.
        unsafe {
            let _: () = msg_send![&*self.view, setPageZoom: z];
        }
    }

    /// Opens the Web Inspector (Safari's) alongside the page. Returns false if this WebKit
    /// version does not support it (private API: checked first).
    pub fn inspect(&self) -> bool {
        // SAFETY: live view on the main thread; selectors are checked before calling.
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

    /// The color visible outside the page area (during overscroll, or to the right and below
    /// content laid out with `set_layout_size`).
    pub fn set_under_page(&self, rgb: [f64; 3]) {
        // SAFETY: live view on the main thread.
        unsafe { set_under_page(&self.view, rgb) }
    }

    /// Lays out the page at `size` (points) regardless of the view's actual size, or (`None`) at
    /// the view's size as usual. Returns false if this WebKit version does not allow it (private API).
    pub fn set_layout_size(&self, size: Option<[f64; 2]>) -> bool {
        // SAFETY: live view on the main thread; private selectors are checked first:
        // `_setFixedLayoutSize:` takes a `CGSize` and `_setLayoutMode:` takes a `_WKLayoutMode`
        // (`NSInteger`: 0 = view size, 1 = fixed size).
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

    /// Whether the page can be laid out at a different size than the view (`set_layout_size`).
    pub fn can_fix_layout(&self) -> bool {
        // SAFETY: live view on the main thread.
        unsafe { responds(&self.view, sel!(_setLayoutMode:)) && responds(&self.view, sel!(_setFixedLayoutSize:)) }
    }

    /// With `false`, WebKit paints, animates, and plays media even when the window is occluded
    /// (behind another app, on another Space…), as if visible. Defaults to `true`.
    pub fn set_occlusion_detection(&self, on: bool) {
        // SAFETY: live view on the main thread; the private selector is checked first.
        unsafe {
            if responds(&self.view, sel!(_setWindowOcclusionDetectionEnabled:)) {
                let _: () = msg_send![&*self.view, _setWindowOcclusionDetectionEnabled: on];
            }
        }
    }

    /// Whether the view is in an on-screen window (even if occluded): without this WebKit does not
    /// paint. False when detached, minimized, or when the app is hidden (⌘H).
    pub fn in_visible_window(&self) -> bool {
        // SAFETY: live view on the main thread; `window` may be nil.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            match window.as_ref() {
                Some(w) => msg_send![w, isVisible],
                None => false,
            }
        }
    }

    /// Captures the visible portion of the page as PNG at 1 pixel per CSS pixel. `done` is called
    /// once on the main thread.
    pub fn snapshot(&self, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        self.snapshot_area(None, 1.0, done);
    }

    /// Like `snapshot`, capturing `rect` of the view (in points, from top-left) scaled by `scale`
    /// (1 = one pixel per CSS pixel).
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
            // SAFETY: WebKit passes a live NSImage or NSError on the main thread.
            let r = unsafe {
                match (image.as_ref(), error.as_ref()) {
                    (Some(img), _) => png_of(img).ok_or_else(|| "Could not encode the snapshot.".to_string()),
                    (None, Some(e)) => Err(error_text(e)),
                    (None, None) => Err("WebKit returned no snapshot.".into()),
                }
            };
            done(r);
        });
        // SAFETY: live view on the main thread; `snapshotWidth` is an NSNumber in points. WebKit
        // invokes the block on the main thread.
        unsafe {
            let config: Retained<AnyObject> = msg_send![cls, new];
            let window: *mut AnyObject = msg_send![&*self.view, window];
            let backing: f64 = window.as_ref().map_or(1.0, |w| msg_send![w, backingScaleFactor]);
            let bounds: NSRect = msg_send![&*self.view, bounds];
            let mut wide = bounds.size.width;
            if let Some(rect) = rect {
                // `rect` is in the view's coordinate system, which is top-down in WKWebView. Since
                // it comes from the page, anything outside the view has nothing to capture and
                // would only waste memory.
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

    /// Runs the body of a function (`return`) in the page and returns its result as text. If a body
    /// is not valid JavaScript (`SyntaxError`, raised before running anything), tries the next one.
    /// `done` is called once on the main thread.
    ///
    /// `gesture`: counts as user-initiated (opening windows, copying…), and the body can `await`.
    /// Only use for actions on the page: inspecting the page also runs its own code (overridden
    /// methods), which could abuse the gesture.
    pub fn eval(&self, bodies: Vec<String>, gesture: bool, done: impl FnOnce(Result<String, String>) + 'static) {
        run_js(self.view.clone(), bodies.into(), Run { isolated: false, gesture }, Box::new(done));
    }

    /// Same as `eval`, but in `WKContentWorld.defaultClientWorld` (isolated from page scripts).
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
        // SAFETY: live view and delegate on the main thread: stop observing before dropping it.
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

/// Clamps `[x, y, width, height]` to the portion inside a view of `size`, at least 1 point wide/tall.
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

/// Maximum result size the page may return, in UTF-16 code units. Controlled by the page (including
/// JSON built by midterm if the page overrides `JSON.stringify`) and converted on the window thread.
const RESULT_MAX: usize = 2_000_000;

/// Maximum length read from a page exception, whose text is page-controlled.
const ERROR_MAX: usize = 10_000;

/// Converts a script return value to text. Arrays and objects are rejected: their description can
/// be far larger than the values themselves (repeated strings), and callers wanting them use JSON.
///
/// # Safety
/// `v` is a live object.
unsafe fn script_text(v: &AnyObject) -> Result<String, String> {
    if let Some(s) = v.downcast_ref::<NSString>() {
        return if s.length() > RESULT_MAX {
            Err("The page returned too much data.".into())
        } else {
            Ok(s.to_string())
        };
    }
    // SAFETY: `isKindOfClass:` and `description` are NSObject methods.
    unsafe {
        let simple = [class!(NSNumber), class!(NSNull), class!(NSDate)];
        if !simple.iter().any(|&c| msg_send![v, isKindOfClass: c]) {
            return Err("The script returned an object: use JSON.stringify.".into());
        }
        let d: *mut NSString = msg_send![v, description];
        Ok(d.as_ref().map(|d| d.to_string()).unwrap_or_default())
    }
}

/// Where a script runs (page world or isolated world) and whether it counts as a user gesture.
#[derive(Clone, Copy)]
struct Run {
    isolated: bool,
    gesture: bool,
}

fn run_js(view: Retained<AnyObject>, mut bodies: VecDeque<String>, run: Run, done: JsDone) {
    // The public API always counts as a user gesture. Before macOS 27 the private one that does not
    // has no async variant.
    let quiet = sel!(_evaluateJavaScript:withSourceURL:inFrame:inContentWorld:withUserGesture:completionHandler:);
    // SAFETY: live view on the main thread.
    if !run.gesture && !unsafe { responds(&view, quiet) } {
        return done(Err("This WebKit cannot run JavaScript for midterm.".into()));
    }
    let Some(body) = bodies.pop_front() else { return done(Err("Nothing to run.".into())) };
    let state = Cell::new(Some((done, bodies)));
    let target = view.clone();
    let block = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
        let Some((done, rest)) = state.take() else { return };
        // SAFETY: WebKit passes live (or null) objects on the main thread.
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
    // SAFETY: live view on the main thread; null arguments and frame mean the main frame with no
    // arguments. WebKit invokes the block on the main thread.
    unsafe {
        let world = class!(WKContentWorld);
        let world: *mut AnyObject =
            if run.isolated { msg_send![world, defaultClientWorld] } else { msg_send![world, pageWorld] };
        let none: *mut AnyObject = std::ptr::null_mut();
        if run.gesture {
            let src = NSString::from_str(&body);
            let _: () = msg_send![
                &*view,
                callAsyncJavaScript: &*src,
                arguments: none,
                inFrame: none,
                inContentWorld: world,
                completionHandler: &*block
            ];
        } else {
            let src = NSString::from_str(&format!("(function () {{\n{body}\n}})()"));
            let _: () = msg_send![
                &*view,
                _evaluateJavaScript: &*src,
                withSourceURL: none,
                inFrame: none,
                inContentWorld: world,
                withUserGesture: false,
                completionHandler: &*block
            ];
        }
    }
}

/// Registers `script` and the `name` message handler on a new view's configuration, plus the
/// isolated `midtermPicker` handler in `WKContentWorld.defaultClientWorld`.
///
/// # Safety
/// Live objects on the main thread.
unsafe fn add_console(config: &AnyObject, delegate: &AnyObject, script: &str, name: &str) {
    let Some(script_cls) = AnyClass::get(c"WKUserScript") else { return };
    // SAFETY: WKWebViewConfiguration, WKUserScript, and WKUserContentController methods.
    unsafe {
        let ucc: *mut AnyObject = msg_send![config, userContentController];
        let Some(ucc) = ucc.as_ref() else { return };
        let src = NSString::from_str(script);
        let alloc: Allocated<AnyObject> = msg_send![script_cls, alloc];
        // WKUserScriptInjectionTimeAtDocumentStart; main frame only (skip ads, etc.).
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

/// Encodes an NSImage as PNG (using the pixels from its best representation).
///
/// # Safety
/// `img` is a live NSImage on the main thread.
unsafe fn png_of(img: &AnyObject) -> Option<Vec<u8>> {
    // SAFETY: NSImage, NSBitmapImageRep, NSDictionary, and NSData methods; the bytes live as long
    // as the data object and are copied before dropping it.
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
        // A page, an opaque-origin iframe, and midterm (regardless of the open page).
        assert!(!hop(false, None, Some("LOCALHOST"), local));
        assert!(hop(false, None, Some("evil.example"), local));
        assert!(hop(false, None, None, local));
        assert!(!hop(true, None, Some("evil.example"), local) && !hop(true, None, None, local));
        // Redirects: allowed only if it never left the site at any hop.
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
        // Isolated, spaced-out crashes always reload.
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

/// Message from a WebKit NSError: uses the JavaScript exception message if present.
///
/// # Safety
/// `e` is a live NSError.
unsafe fn error_text(e: &AnyObject) -> String {
    let cut = |s: &NSString| {
        let n = s.length().min(ERROR_MAX);
        let mut units = vec![0u16; n];
        // SAFETY: `n` code units fit in `units` and are within the string's bounds.
        let _: () = unsafe { msg_send![s, getCharacters: units.as_mut_ptr(), range: NSRange::new(0, n)] };
        String::from_utf16_lossy(&units)
    };
    // SAFETY: NSError and NSDictionary methods.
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
        // Ours, not WebKit's: without it, ⌘C and friends never reach the menu (`do_command`).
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

        // Does not touch body text or other meta tags.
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
