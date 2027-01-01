//! Prueba de extremo a extremo con `WKWebView` real en el hilo principal, dentro de una ventana
//! fuera de la pantalla y con eventos de AppKit propios (no hacen falta permisos ni tocan el
//! teclado o el ratón de verdad). Comprueba lo que una página no puede hacer por su cuenta y que
//! el usuario sí puede.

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
/// Lo que se espera a algo que tiene que pasar (el primero incluye arrancar WebKit).
const SOON: Duration = Duration::from_secs(15);
/// Lo que se espera a algo que no tiene que pasar.
const QUIET: Duration = Duration::from_millis(600);

fn pump_until(timeout: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    // SAFETY: constante de CoreFoundation. Con harness = false estamos en el hilo principal.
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

/// Una vista que acepta el foco, como la de winit: hace de terminal.
fn host_class() -> &'static AnyClass {
    extern "C" fn yes(_: &AnyObject, _: Sel) -> Bool {
        Bool::YES
    }
    let mut b = ClassBuilder::new(c"MidtermTestHost", class!(NSView)).expect("class");
    // SAFETY: la firma es la de `-(BOOL)acceptsFirstResponder`.
    unsafe { b.add_method(sel!(acceptsFirstResponder), yes as extern "C" fn(_, _) -> _) };
    b.register()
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
        let view = View::new([0.0, 0.0, 0.0], "", "midtermConsole").expect("main thread View");
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), SIZE);
        // SAFETY: AppKit en el hilo principal con las firmas de su API pública.
        let (app, window, host) = unsafe {
            let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
            // NSApplicationActivationPolicyProhibited: ni Dock ni quitar el foco a nadie.
            let _: Bool = msg_send![&*app, setActivationPolicy: 2isize];
            let alloc: *mut AnyObject = msg_send![class!(NSWindow), alloc];
            // Sin bordes (0) y NSBackingStoreBuffered (2).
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
        // SAFETY: ventana y vista vivas, hilo principal.
        let ok: Bool = unsafe { msg_send![&*self.window, makeFirstResponder: &*self.host] };
        assert!(ok.as_bool() && self.host_focused());
    }

    /// Las teclas van a la vista que hace de terminal.
    fn host_focused(&self) -> bool {
        // SAFETY: ventana viva, hilo principal; solo se compara el puntero.
        let fr: *mut AnyObject = unsafe { msg_send![&*self.window, firstResponder] };
        std::ptr::eq(fr.cast_const(), Retained::as_ptr(&self.host).cast())
    }

    fn page(&self, html: &str) {
        self.view.load_html(html, "http://localhost:9/");
        assert!(pump_until(SOON, || self.js("return document.readyState") == "complete" && !self.view.loading()));
        self.events.borrow_mut().clear();
    }

    /// Ejecuta `body` en la página, como un gesto del usuario, y devuelve su resultado.
    fn js(&self, body: &str) -> String {
        self.run(body, true).unwrap_or_else(|e| panic!("{body}: {e}"))
    }

    fn run(&self, body: &str, gesture: bool) -> Result<String, String> {
        let out: Rc<RefCell<Option<Result<String, String>>>> = Rc::default();
        let put = out.clone();
        self.view.eval(vec![body.into()], gesture, move |r| *put.borrow_mut() = Some(r));
        assert!(pump_until(SOON, || out.borrow().is_some()), "no answer to {body}");
        let r = out.borrow_mut().take().unwrap();
        r
    }

    /// Pasa un evento por la cola de la app, como los de verdad (`currentEvent` es él mientras se
    /// reparte).
    fn send(&self, event: &AnyObject) {
        // SAFETY: NSApplication y NSEvent vivos, hilo principal.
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
        // SAFETY: ventana viva, hilo principal.
        unsafe { msg_send![&*self.window, windowNumber] }
    }

    /// Un clic en (`x`, `y`), desde arriba a la izquierda.
    fn click(&self, x: f64, y: f64) {
        // NSEventTypeLeftMouseDown y LeftMouseUp.
        for (kind, pressure) in [(1usize, 1.0f32), (2, 0.0)] {
            let none: *mut AnyObject = std::ptr::null_mut();
            // SAFETY: constructor público de NSEvent con sus tipos.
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

    /// Escribe `text`, tecla a tecla.
    fn type_keys(&self, text: &str) {
        for c in text.chars() {
            let (code, s) = match c {
                '\r' => (36u16, NSString::from_str("\r")),
                '\x1b' => (53, NSString::from_str("\x1b")),
                c => (0, NSString::from_str(&c.to_string())),
            };
            // NSEventTypeKeyDown y KeyUp.
            for kind in [10usize, 11] {
                let none: *mut AnyObject = std::ptr::null_mut();
                // SAFETY: constructor público de NSEvent con sus tipos.
                let ev: Option<Retained<AnyObject>> = unsafe {
                    msg_send![
                        class!(NSEvent), keyEventWithType: kind, location: NSPoint::new(0.0, 0.0),
                        modifierFlags: 0usize, timestamp: 0.0f64, windowNumber: self.number(), context: none,
                        characters: &*s, charactersIgnoringModifiers: &*s, isARepeat: false, keyCode: code
                    ]
                };
                // A la ventana: la app solo reparte las teclas a la que está activa.
                // SAFETY: ventana y evento vivos, hilo principal.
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
    a_crashing_page_is_left_alone(&stage);
    println!("web view: ok");
}

/// Ni `autofocus` ni `focus()` se llevan el teclado; midterm y un clic, sí.
fn focus_stays_in_the_terminal(s: &Stage) {
    let page = "<input id=a autofocus><input id=b style='position:fixed;left:0;top:100px;width:200px;height:40px'>
        <script>setInterval(() => { for (const e of [a, b]) { e.blur(); e.focus(); } }, 50)</script>";
    s.page(page);
    pump(QUIET);
    assert_eq!(s.js("return document.activeElement.id"), "b");
    assert!(s.host_focused(), "the page took the keyboard");
    assert!(!s.events.borrow().iter().any(|e| matches!(e, Event::Focused)));

    // Sin la API privada de WebKit que lo evita, la vista lo rechaza y el foco vuelve al terminal.
    let suppress = |on: bool| {
        // SAFETY: `View::id` es la vista, viva; el selector se comprueba antes.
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

/// Las herramientas de los agentes siguen valiendo en una página sin el teclado: el elemento activo
/// cambia y le llegan `focus` y `blur`, una vez cada uno.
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
    // Con el teclado en la página, WebKit manda los suyos y no se repiten.
    s.js("document.activeElement.blur()");
    s.view.focus();
    assert_eq!(s.js(&act), expected);
    s.focus_host();
}

/// Ni la página ni sus iframes abren ventanas solos; un clic en un enlace, sí.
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
    // Lo que hace un agente cuenta como un gesto: también puede pulsar esos enlaces.
    s.js("document.querySelector('a').click()");
    assert!(pump_until(SOON, || opened().len() == 2), "an agent's click must open the link");
    s.focus_host();
}

/// Al mirar la página se ejecutan los métodos que ella haya cambiado: no pueden abrir ventanas ni
/// nada que pida un gesto, tampoco un poco después. Y lo que devuelve tiene un tope.
fn looking_is_not_a_gesture(s: &Stage) {
    s.page(
        "<p>hi</p><script>Element.prototype.checkVisibility = () => {
            open('https://now.example/'); setTimeout(() => open('https://later.example/'), 50);
            return navigator.userActivation.isActive;
        }</script>",
    );
    // La activación de la carga, que sí es un gesto, tiene que haber pasado.
    assert!(pump_until(SOON, || s.run("return navigator.userActivation.isActive", false).unwrap() == "0"));
    let look = "return document.querySelector('p').checkVisibility()";
    assert_eq!(s.run(look, false).unwrap(), "0");
    pump(QUIET);
    let opened = || s.events.borrow().iter().filter(|e| matches!(e, Event::Popup(_))).count();
    assert_eq!(opened(), 0);
    // Sin la protección se abriría.
    assert_eq!(s.run(look, true).unwrap(), "1");
    assert!(pump_until(SOON, || opened() > 0));
    assert!(s.run("return 'a'.repeat(2000001)", false).is_err());
    // Una lista ocupa poco y su descripción, mucho. Y una excepción lleva el texto que quiera.
    assert!(s.run("return Array(1000).fill('a'.repeat(100000))", false).is_err());
    assert!(s.run("return { a: 1 }", false).is_err());
    assert!(s.run("throw new Error('a'.repeat(1e7))", false).unwrap_err().len() <= 10_000);
    assert_eq!(s.run("return 1.5", false).unwrap(), "1.5");
    assert_eq!(s.run("return 'a'.repeat(2000000)", false).unwrap().len(), 2_000_000);
}

/// «Apunta y pide»: lo que se señala y la nota los pone el usuario. La página, que ve aparecer el
/// selector, no puede señalar, escribir, enviar ni cancelar por él, ni leer la nota.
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

    // Señalar y escribir la nota, con el ratón y el teclado.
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

    // Esc cancela antes de señalar y con la nota abierta.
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

/// El proceso de la página que se cierra de golpe se recarga, pero no sin fin; a mano, sí.
fn a_crashing_page_is_left_alone(s: &Stage) {
    // SAFETY: `View::id` es la vista, viva; el selector se comprueba antes.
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
        // SAFETY: es el proceso de la página de esta prueba.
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
