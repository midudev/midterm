//! End-to-end test with a real `WKWebView` on the main thread inside an offscreen window,
//! driven by synthetic AppKit events (no permissions needed and does not touch the real
//! keyboard or mouse). Verifies what a page cannot do on its own while the user still can.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
use ffi::web::{Event, View};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

const SIZE: NSSize = NSSize { width: 800.0, height: 600.0 };
/// Timeout for events that should happen (the first one includes starting WebKit).
const SOON: Duration = Duration::from_secs(15);
/// Wait time for events that should not happen.
const QUIET: Duration = Duration::from_millis(600);

fn pump_until(timeout: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    // SAFETY: CoreFoundation constant. With harness = false we are on the main thread.
    let mode = unsafe { kCFRunLoopDefaultMode };
    while !cond() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        CFRunLoop::run_in_mode(mode, remaining.min(Duration::from_millis(20)), true);
    }
    true
}

fn pump(time: Duration) {
    pump_until(time, || false);
}

/// A view that accepts focus, like winit's: acts as the terminal.
fn host_class() -> &'static AnyClass {
    extern "C" fn yes(_: &AnyObject, _: Sel) -> Bool {
        Bool::YES
    }
    let mut b = ClassBuilder::new(c"MidtermTestHost", class!(NSView)).expect("class");
    // SAFETY: signature matches `-(BOOL)acceptsFirstResponder`.
    unsafe { b.add_method(sel!(acceptsFirstResponder), yes as extern "C" fn(_, _) -> _) };
    b.register()
}

fn run_in(view: &View, body: &str, gesture: bool) -> Result<String, String> {
    let out: Rc<RefCell<Option<Result<String, String>>>> = Rc::default();
    let put = out.clone();
    view.eval(vec![body.into()], gesture, move |r| *put.borrow_mut() = Some(r));
    assert!(pump_until(SOON, || out.borrow().is_some()), "no answer to {body}");
    let r = out.borrow_mut().take().unwrap();
    r
}

struct Stage {
    app: Retained<AnyObject>,
    window: Retained<AnyObject>,
    host: Retained<NSView>,
    view: View,
    events: Rc<RefCell<Vec<Event>>>,
}

impl Stage {
    fn new() -> Stage {
        let events: Rc<RefCell<Vec<Event>>> = Rc::default();
        let log = events.clone();
        ffi::web::set_handler(move |_, ev| log.borrow_mut().push(ev));
        let view = View::new([0.0, 0.0, 0.0], "", "midtermConsole", false).expect("main thread View");
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), SIZE);
        // SAFETY: AppKit on the main thread using its public API signatures.
        let (app, window, host) = unsafe {
            let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
            // NSApplicationActivationPolicyProhibited: no Dock icon and does not steal focus.
            let _: Bool = msg_send![&*app, setActivationPolicy: 2isize];
            let alloc: *mut AnyObject = msg_send![class!(NSWindow), alloc];
            // Borderless (0) and NSBackingStoreBuffered (2).
            let window: *mut AnyObject =
                msg_send![alloc, initWithContentRect: frame, styleMask: 0usize, backing: 2usize, defer: false];
            let window = Retained::from_raw(window).expect("window");
            let _: () = msg_send![&*window, setReleasedWhenClosed: false];
            let alloc: *mut AnyObject = msg_send![host_class(), alloc];
            let host: *mut AnyObject = msg_send![alloc, initWithFrame: frame];
            let host: Retained<NSView> = Retained::from_raw(host.cast()).expect("host");
            let _: () = msg_send![&*window, setContentView: &*host];
            let _: () = msg_send![&*window, setFrameOrigin: NSPoint::new(-6000.0, -6000.0)];
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![&*window, orderBack: none];
            (app, window, host)
        };
        view.set_frame([0.0, 0.0, SIZE.width, SIZE.height]);
        view.add_to(&host);
        view.set_occlusion_detection(false);
        let stage = Stage { app, window, host, view, events };
        stage.focus_host();
        stage
    }

    fn focus_host(&self) {
        // SAFETY: live window and view on the main thread.
        let ok: Bool = unsafe { msg_send![&*self.window, makeFirstResponder: &*self.host] };
        assert!(ok.as_bool() && self.host_focused());
    }

    /// Key events go to the view acting as the terminal.
    fn host_focused(&self) -> bool {
        // SAFETY: live window on the main thread; pointer comparison only.
        let fr: *mut AnyObject = unsafe { msg_send![&*self.window, firstResponder] };
        std::ptr::eq(fr.cast_const(), Retained::as_ptr(&self.host).cast())
    }

    fn page(&self, html: &str) {
        self.view.load_html(html, "http://localhost:9/");
        assert!(pump_until(SOON, || self.js("return document.readyState") == "complete" && !self.view.loading()));
        self.events.borrow_mut().clear();
    }

    /// Evaluates `body` in the page as a user gesture and returns its result.
    fn js(&self, body: &str) -> String {
        self.run(body, true).unwrap_or_else(|e| panic!("{body}: {e}"))
    }

    fn run(&self, body: &str, gesture: bool) -> Result<String, String> {
        run_in(&self.view, body, gesture)
    }

    /// Dispatches an event through the app queue like real events (`currentEvent` points to it
    /// while being dispatched).
    fn send(&self, event: &AnyObject) {
        // SAFETY: live NSApplication and NSEvent on the main thread.
        unsafe {
            let _: () = msg_send![&*self.app, postEvent: event, atStart: true];
            let none: *mut AnyObject = std::ptr::null_mut();
            let mode = NSString::from_str("kCFRunLoopDefaultMode");
            let next: *mut AnyObject = msg_send![
                &*self.app, nextEventMatchingMask: u64::MAX, untilDate: none, inMode: &*mode, dequeue: true
            ];
            let _: () = msg_send![&*self.app, sendEvent: next.as_ref().expect("event")];
        }
    }

    fn number(&self) -> isize {
        // SAFETY: live window on the main thread.
        unsafe { msg_send![&*self.window, windowNumber] }
    }

    /// Click at (`x`, `y`), measured from the top-left corner.
    fn click(&self, x: f64, y: f64) {
        // NSEventTypeLeftMouseDown and LeftMouseUp.
        for (kind, pressure) in [(1usize, 1.0f32), (2, 0.0)] {
            let none: *mut AnyObject = std::ptr::null_mut();
            // SAFETY: public NSEvent constructor with matching argument types.
            let ev: Option<Retained<AnyObject>> = unsafe {
                msg_send![
                    class!(NSEvent), mouseEventWithType: kind, location: NSPoint::new(x, SIZE.height - y),
                    modifierFlags: 0usize, timestamp: 0.0f64, windowNumber: self.number(), context: none,
                    eventNumber: 0isize, clickCount: 1isize, pressure: pressure
                ]
            };
            self.send(&ev.expect("mouse event"));
        }
    }

    /// Types `text`, one key at a time.
    fn type_keys(&self, text: &str) {
        for c in text.chars() {
            let (code, s) = match c {
                '\r' => (36u16, NSString::from_str("\r")),
                '\x1b' => (53, NSString::from_str("\x1b")),
                c => (0, NSString::from_str(&c.to_string())),
            };
            // NSEventTypeKeyDown and KeyUp.
            for kind in [10usize, 11] {
                let none: *mut AnyObject = std::ptr::null_mut();
                // SAFETY: public NSEvent constructor with matching argument types.
                let ev: Option<Retained<AnyObject>> = unsafe {
                    msg_send![
                        class!(NSEvent), keyEventWithType: kind, location: NSPoint::new(0.0, 0.0),
                        modifierFlags: 0usize, timestamp: 0.0f64, windowNumber: self.number(), context: none,
                        characters: &*s, charactersIgnoringModifiers: &*s, isARepeat: false, keyCode: code
                    ]
                };
                // Send directly to the window: the app only routes key events to the active window.
                // SAFETY: live window and event on the main thread.
                unsafe {
                    let _: () = msg_send![&*self.window, sendEvent: &*ev.expect("key event")];
                }
            }
            pump(Duration::from_millis(50));
        }
    }
}

pub fn main() {
    let stage = Stage::new();
    focus_stays_in_the_terminal(&stage);
    agents_act_without_the_keyboard(&stage);
    windows_need_a_click(&stage);
    looking_is_not_a_gesture(&stage);
    only_the_user_picks(&stage);
    isolated_pages_know_nothing(&stage);
    a_crashing_page_is_left_alone(&stage);
    println!("web view: ok");
}

/// Neither `autofocus` nor `focus()` steals keyboard focus; midterm and a user click do.
fn focus_stays_in_the_terminal(s: &Stage) {
    let page = "<input id=a autofocus><input id=b style='position:fixed;left:0;top:100px;width:200px;height:40px'>
        <script>setInterval(() => { for (const e of [a, b]) { e.blur(); e.focus(); } }, 50)</script>";
    s.page(page);
    pump(QUIET);
    assert_eq!(s.js("return document.activeElement.id"), "b");
    assert!(s.host_focused(), "the page took the keyboard");
    assert!(!s.events.borrow().iter().any(|e| matches!(e, Event::Focused)));

    // Without the private WebKit API that prevents it, the view rejects it and focus returns to the terminal.
    let suppress = |on: bool| {
        // SAFETY: `View::id` is the live view; selector availability is checked first.
        unsafe {
            let view = (s.view.id() as *mut AnyObject).as_ref().unwrap();
            let sel = sel!(_setShouldSuppressFirstResponderChanges:);
            if msg_send![view, respondsToSelector: sel] {
                let _: () = msg_send![view, _setShouldSuppressFirstResponderChanges: on];
            }
        }
    };
    suppress(false);
    pump(QUIET);
    s.js("for (const t of [1, 2]) clearInterval(t); a.focus(); b.focus()");
    assert!(pump_until(SOON, || s.host_focused()), "a refused page left the window without a first responder");
    assert!(!s.events.borrow().iter().any(|e| matches!(e, Event::Focused)));
    suppress(true);

    s.view.focus();
    assert!(s.view.focused() && !s.host_focused());
    s.view.focus_host();
    assert!(s.host_focused());

    s.click(100.0, 120.0);
    assert!(pump_until(SOON, || s.view.focused()), "a click must give the page the keyboard");
    assert!(s.events.borrow().iter().any(|e| matches!(e, Event::Focused)));
    s.focus_host();
}

/// Agent tools still work on an unfocused page: the active element changes and receives `focus`
/// and `blur`, once each.
fn agents_act_without_the_keyboard(s: &Stage) {
    let page = "<input id=a><div id=c contenteditable>old</div><button id=go>Go</button><script>
        window.log = [];
        for (const t of ['focus', 'blur']) addEventListener(t, (e) => log.push(t + ' ' + e.target.id), true);
        go.onclick = () => log.push('click');
        </script>";
    let act = "const m = window.__tools ||= (TOOLS);
        log.length = 0;
        await m.fill({ selector: '#a', value: 'hola' });
        await m.fill({ selector: '#c', value: 'nuevo' });
        await m.click({ selector: '#go' });
        return [a.value, c.textContent, document.activeElement.id, ...log].join()";
    let act = act.replace("TOOLS", include_str!("../../../../src/app/mcppage.js"));
    let expected = "hola,nuevo,go,focus a,blur a,focus c,blur c,focus go,click";
    s.page(page);
    assert_eq!(s.js(&act), expected);
    assert!(s.host_focused(), "an agent's action took the keyboard");
    // When the page has keyboard focus, WebKit sends its own events without duplicating them.
    s.js("document.activeElement.blur()");
    s.view.focus();
    assert_eq!(s.js(&act), expected);
    s.focus_host();
}

/// Neither the page nor its iframes can open windows on their own; clicking a link can.
fn windows_need_a_click(s: &Stage) {
    let page = "<a href='https://clicked.example/' target=_blank
        style='position:fixed;left:0;top:100px;width:200px;height:40px;display:block'>link</a>
        <iframe src=\"data:text/html,<script>setInterval(() => open('https://frame.example/'), 50)</script>\"></iframe>
        <script>const t = setInterval(() => open('https://page.example/'), 50)</script>";
    s.page(page);
    let opened = || -> Vec<String> {
        let events = s.events.borrow();
        events.iter().filter_map(|e| if let Event::Popup(u) = e { Some(u.clone()) } else { None }).collect()
    };
    pump(QUIET);
    assert_eq!(opened(), [""; 0]);
    s.js("clearInterval(t); document.querySelector('iframe').remove()");
    s.events.borrow_mut().clear();
    s.click(100.0, 120.0);
    assert!(pump_until(SOON, || !opened().is_empty()), "a clicked link must open");
    assert_eq!(opened(), ["https://clicked.example/"]);
    // Agent actions count as a user gesture: they can click those links too.
    s.js("document.querySelector('a').click()");
    assert!(pump_until(SOON, || opened().len() == 2), "an agent's click must open the link");
    s.focus_host();
}

/// Inspecting the page runs any prototype methods it may have overridden: they cannot open windows
/// or trigger gesture-gated APIs, not even shortly after. Return values are also size-capped.
fn looking_is_not_a_gesture(s: &Stage) {
    s.page(
        "<p>hi</p><script>Element.prototype.checkVisibility = () => {
            open('https://now.example/'); setTimeout(() => open('https://later.example/'), 50);
            return navigator.userActivation.isActive;
        }</script>",
    );
    // User activation from the page load (which is a gesture) must have expired first.
    assert!(pump_until(SOON, || s.run("return navigator.userActivation.isActive", false).unwrap() == "0"));
    let look = "return document.querySelector('p').checkVisibility()";
    assert_eq!(s.run(look, false).unwrap(), "0");
    pump(QUIET);
    let opened = || s.events.borrow().iter().filter(|e| matches!(e, Event::Popup(_))).count();
    assert_eq!(opened(), 0);
    // Without the protection, it would open a popup.
    assert_eq!(s.run(look, true).unwrap(), "1");
    assert!(pump_until(SOON, || opened() > 0));
    assert!(s.run("return 'a'.repeat(2000001)", false).is_err());
    // An array can be small while its string representation is huge, and an exception can carry arbitrary text.
    assert!(s.run("return Array(1000).fill('a'.repeat(100000))", false).is_err());
    assert!(s.run("return { a: 1 }", false).is_err());
    assert!(s.run("throw new Error('a'.repeat(1e7))", false).unwrap_err().len() <= 10_000);
    assert_eq!(s.run("return 1.5", false).unwrap(), "1.5");
    assert_eq!(s.run("return 'a'.repeat(2000000)", false).unwrap().len(), 2_000_000);
}

/// Click-to-Prompt: only the user selects elements and types the note. The page, which sees the
/// picker appear, cannot pick, type, submit, or cancel on their behalf, nor read the note.
fn only_the_user_picks(s: &Stage) {
    let page = "<button id=ok style='position:fixed;left:0;top:100px;width:200px;height:40px'>Save</button><script>
        window.keys = ''; window.seen = 0;
        addEventListener('keydown', (e) => {
            if (!e.isTrusted) return;
            keys += e.key;
            if (e.key === 'Enter') document.execCommand('insertText', false, 'ATTACK');
        }, true);
        setInterval(() => {
            const root = document.getElementById('__midterm_picker_root');
            if (!root) return;
            seen++;
            const at = { bubbles: true, composed: true, clientX: 50, clientY: 120 };
            for (const t of ['mousemove', 'mousedown', 'mouseup']) root.dispatchEvent(new MouseEvent(t, at));
            document.execCommand('insertText', false, 'ATTACK');
            const input = (root.shadowRoot || root).querySelector('input') || window[0]?.document.querySelector('input');
            const fields = [root, document, document.activeElement, input].filter(Boolean);
            for (const f of fields) {
                if (f === input) f.value = 'ATTACK';
                for (const key of ['Escape', 'Enter']) f.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, composed: true }));
            }
        }, 20);
        </script>";
    let picker = format!(
        "const __MIDTERM_PICK_TOKEN = 'token';\nconst __MIDTERM_PICK_NOTE = 'note';\n{}",
        include_str!("../../../../src/web/picker.js")
    );
    let start = || {
        s.events.borrow_mut().clear();
        s.view.eval_isolated(vec![picker.clone()], |r| assert_eq!(r.as_deref(), Ok("ok")));
        assert!(pump_until(SOON, || s.js("return !!document.getElementById('__midterm_picker_root')") == "1"));
    };
    let sent = || -> Vec<String> {
        let events = s.events.borrow();
        events.iter().filter_map(|e| if let Event::Picker(p) = e { Some(p.clone()) } else { None }).collect()
    };
    s.page(page);
    start();
    pump(QUIET);
    assert_eq!(sent(), [""; 0], "the page used the picker by itself");
    assert!(s.js("return seen").parse::<u32>().unwrap() > 5);

    // Pick an element and type the note using mouse and keyboard.
    s.click(100.0, 120.0);
    assert!(pump_until(SOON, || s.view.focused()));
    pump(QUIET);
    s.js("keys = ''");
    s.type_keys("hola\r");
    assert!(pump_until(SOON, || !sent().is_empty()), "the user's selection was not sent");
    let picks = sent();
    assert_eq!(picks.len(), 1);
    assert!(
        picks[0].contains("__midterm_pick\"") && picks[0].contains("#ok") && picks[0].contains("token"),
        "{picks:?}"
    );
    assert!(picks[0].contains(r#"\"note\":\"hola\""#), "{picks:?}");
    assert_eq!(s.js("return keys"), "", "the page read the note");

    // Esc cancels both before picking and while the note input is open.
    for picked in [false, true] {
        start();
        if picked {
            s.click(100.0, 120.0);
            pump(QUIET);
        }
        s.type_keys("\x1b");
        assert!(pump_until(SOON, || !sent().is_empty()), "Esc did not cancel (note open: {picked})");
        assert!(sent()[0].contains("__midterm_pick_cancel"));
        assert_eq!(s.js("return String(document.getElementById('__midterm_picker_root'))"), "null");
    }
    s.focus_host();
}

/// Isolated views do not see what the others saved, nor the other way around; they share their own
/// data, which is gone once the last of them closes.
fn isolated_pages_know_nothing(s: &Stage) {
    const READ: &str = "return document.cookie + '|' + Object.keys(localStorage).sort()";
    let open = || {
        let view = View::new([0.0, 0.0, 0.0], "", "midtermConsole", true).expect("isolated view");
        view.load_html("<p>hi</p>", "http://localhost:9/");
        let ready = "return document.readyState + ' ' + location.host";
        assert!(pump_until(SOON, || run_in(&view, ready, false).as_deref() == Ok("complete localhost:9")));
        view
    };
    let read = |view: &View| run_in(view, READ, false).unwrap();
    s.page("<p>hi</p>");
    s.js("document.cookie = 'saved=1; max-age=600'; localStorage.saved = 1");
    assert_eq!(s.js(READ), "saved=1|saved");

    // Like one turn of the app's event loop, which releases what WebKit returned autoreleased.
    objc2::rc::autoreleasepool(|_| {
        let first = open();
        assert_eq!(read(&first), "|", "an isolated page sees the saved logins");
        run_in(&first, "document.cookie = 'mine=1; max-age=600'; localStorage.mine = 1", false).unwrap();
        let second = open();
        assert!(pump_until(SOON, || read(&second) == "mine=1|mine"), "{}", read(&second));
        drop(first);
        assert_eq!(read(&second), "mine=1|mine", "closing one page must not log out the others");
    });
    assert_eq!(s.js(READ), "saved=1|saved", "an isolated page reached the saved data");
    pump(QUIET);
    objc2::rc::autoreleasepool(|_| assert_eq!(read(&open()), "|", "the isolated data outlived its last page"));

    s.js("document.cookie = 'saved=; max-age=0'; localStorage.clear()");
}

/// A crashing web content process reloads automatically, but not endlessly; manual reload still works.
fn a_crashing_page_is_left_alone(s: &Stage) {
    // SAFETY: `View::id` is the live view; selector availability is checked first.
    let pid = || unsafe {
        let view = (s.view.id() as *mut AnyObject).as_ref().unwrap();
        let known: bool = msg_send![view, respondsToSelector: sel!(_webProcessIdentifier)];
        if known {
            msg_send![view, _webProcessIdentifier]
        } else {
            0i32
        }
    };
    let ready = || !s.view.loading() && s.view.title().as_deref() == Some("crash");
    s.view.load("data:text/html,<title>crash</title>");
    assert!(pump_until(SOON, ready));
    if pid() == 0 {
        return;
    }
    let crashed = || s.events.borrow().iter().any(|e| matches!(e, Event::Crashed));
    for round in 1..=3 {
        let old = pid();
        s.events.borrow_mut().clear();
        assert!(old > 0);
        // SAFETY: this is the web content process spawned by this test.
        assert_eq!(unsafe { libc::kill(old, libc::SIGKILL) }, 0);
        if round < 3 {
            assert!(pump_until(SOON, || pid() != old && pid() != 0 && ready()), "crash {round}: not reloaded");
            assert!(!crashed());
        } else {
            assert!(pump_until(SOON, crashed), "it keeps reloading");
            pump(QUIET);
            assert!(!s.events.borrow().iter().any(|e| matches!(e, Event::Started)));
        }
    }
    s.view.reload();
    assert!(pump_until(SOON, || pid() != 0 && ready()), "the user could not retry");
}
