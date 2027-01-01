//! macOS: la ventana de AppKit con el contenido bajo la barra de título y los botones de colores
//! centrados en la de pestañas.

use winit::platform::macos::{OptionAsAlt, WindowAttributesExtMacOS, WindowExtMacOS};
use winit::window::{Window, WindowAttributes};

use crate::config::Config;

/// El icono del Dock cuenta los paneles que esperan una respuesta en todas las ventanas.
pub fn dock_waiting(count: usize) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let Some(mtm) = MainThreadMarker::new() else { return };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    NSApplication::sharedApplication(mtm).dockTile().setBadgeLabel(label.as_deref());
}

fn option_as_alt(cfg: &Config) -> OptionAsAlt {
    match cfg.option_as_alt.as_str() {
        "both" => OptionAsAlt::Both,
        "left" => OptionAsAlt::OnlyLeft,
        "right" => OptionAsAlt::OnlyRight,
        _ => OptionAsAlt::None,
    }
}

/// Lo de macOS al crear la ventana: el contenido ocupa también la barra de título (transparente
/// y sin título: la de pestañas hace de barra) y ⌥ escribe como Alt si así se ha configurado.
pub fn window_attrs(attrs: WindowAttributes, cfg: &Config) -> WindowAttributes {
    attrs
        .with_titlebar_transparent(true)
        .with_fullsize_content_view(true)
        .with_title_hidden(true)
        .with_option_as_alt(option_as_alt(cfg))
}

/// Lo que cambia en una ventana abierta al cambiar la configuración: ⌥ como Alt.
pub fn apply_config(window: &Window, cfg: &Config) {
    window.set_option_as_alt(option_as_alt(cfg));
}

/// Centra en vertical los botones de la ventana (cerrar, minimizar y zoom) en una barra de
/// `bar_h` puntos. AppKit los deja a la altura de su barra de título, más baja que la de
/// pestañas, y los recoloca al cambiar el tamaño, el foco o la pantalla completa: hay que volver
/// a llamarla tras cada cambio. En pantalla completa no hay botones en la barra y no se toca.
pub fn center_window_buttons(window: &Window, bar_h: f32) {
    use objc2_app_kit::NSWindowButton;

    if window.fullscreen().is_some() || bar_h <= 0.0 {
        return;
    }
    let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) else { return };
    let (bar_h, scale) = (bar_h as f64, window.scale_factor());
    let buttons = [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton]
        .map(|kind| ns_window.standardWindowButton(kind));
    let Some(close) = &buttons[0] else { return };
    let Some(titlebar) = ffi::appkit::superview(close) else { return };
    let Some(container) = ffi::appkit::superview(&titlebar) else { return };
    // El contenedor de la barra de título pasa a medir lo que la de pestañas, pegado arriba
    // (en AppKit la y crece hacia arriba). Si no, los botones quedarían fuera y no se podrían pulsar.
    let win = ns_window.frame();
    let mut frame = container.frame();
    let top = win.size.height - bar_h;
    if frame.size.height != bar_h || frame.origin.y != top {
        frame.size.height = bar_h;
        frame.origin.y = top;
        container.setFrame(frame);
    }
    let tb = titlebar.frame();
    for b in buttons.iter().flatten() {
        let mut origin = b.frame().origin;
        let y = ((tb.size.height - b.frame().size.height) / 2.0 * scale).round() / scale;
        if origin.y != y {
            origin.y = y;
            b.setFrameOrigin(origin);
        }
    }
}

/// Amplía la ventana o la devuelve a su tamaño, como el botón verde con ⌥ (el doble clic en la
/// barra de pestañas). `Window::set_maximized` hace en macOS toda la animación del zoom ahí
/// mismo, dentro del evento que se está atendiendo: winit guarda los `Resized` de cada paso
/// para cuando acabe y el contenido no sigue a la ventana. Pedido para la siguiente vuelta del
/// bucle, cada paso llega a tiempo de pintarse (ver `WindowEvent::Resized`).
pub fn toggle_zoom(window: &Window) {
    if let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) {
        ffi::appkit::zoom_later(&ns_window);
    }
}

/// Sin animaciones (`anim::off`), macOS abre y cierra la ventana sin su zoom; con ellas, el de
/// siempre.
pub fn set_window_animation(window: &Window) {
    use objc2_app_kit::NSWindowAnimationBehavior;
    if let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) {
        let off = crate::anim::off();
        ns_window.setAnimationBehavior(if off {
            NSWindowAnimationBehavior::None
        } else {
            NSWindowAnimationBehavior::Default
        });
    }
}

/// Enseña una ventana creada oculta, como lo hace winit al crearla: al frente y, si `active`,
/// con el teclado.
pub fn show_window(window: &Window, active: bool) {
    if let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) {
        if active {
            ns_window.makeKeyAndOrderFront(None);
        } else {
            ns_window.orderFront(None);
        }
    }
}

/// Que macOS no mueva la ventana por su cuenta al pulsar en nuestra vista. Con el contenido
/// bajo la barra de título, que `center_window_buttons` estira a todo el alto de la de pestañas,
/// AppKit pregunta a la vista si un clic ahí puede mover la ventana; `NSView` dice que sí
/// mientras no sea opaca, y entonces es el servidor de ventanas quien la arrastra (aunque se
/// pulse en una pestaña) y quien atiende el doble clic, que chocaba con el nuestro. Así toda la
/// barra es nuestra: `tab_bar_click` mueve la ventana desde los huecos y hace el doble clic.
pub fn keep_window_still(window: &Window) {
    if let Some(view) = ffi::appkit::view(window) {
        ffi::appkit::keep_window_still(&view);
    }
}

/// El doble clic en la barra de pestañas: lo que pida Ajustes del Sistema (Escritorio y Dock,
/// "Doble clic en la barra de título de una ventana para"). Minimizar, no hacer nada o, si no,
/// ampliar con `toggle_zoom`.
pub fn titlebar_double_click(window: &Window) {
    use objc2_foundation::{NSString, NSUserDefaults};

    let key = NSString::from_str("AppleActionOnDoubleClick");
    let action = NSUserDefaults::standardUserDefaults().stringForKey(&key).map(|s| s.to_string());
    match action.as_deref() {
        Some("Minimize") => window.set_minimized(true),
        Some("None") => {},
        _ => toggle_zoom(window),
    }
}

/// Dónde está ahora el ratón dentro de la ventana, en píxeles físicos y con el origen arriba a
/// la izquierda (como `CursorMoved`). Mientras se arrastra un archivo desde otra app macOS no
/// manda movimientos del ratón, así que al soltarlo hay que preguntarlo.
pub fn mouse_in_window(window: &Window) -> Option<(f32, f32)> {
    let view = ffi::appkit::view(window)?;
    let in_window = view.window()?.mouseLocationOutsideOfEventStream();
    // La vista de winit está volteada (`isFlipped`): convertida, la y ya crece hacia abajo.
    let p = view.convertPoint_fromView(in_window, None);
    let scale = window.scale_factor();
    Some(((p.x * scale) as f32, (p.y * scale) as f32))
}

/// Pruebas: el número de la ventana para el servidor de ventanas (las capturas con `ffi::shot`).
#[cfg(feature = "bench")]
pub fn window_number(window: &Window) -> Option<isize> {
    Some(ffi::appkit::view(window)?.window()?.windowNumber())
}

/// Pruebas: la ventana `number` tal como la compone el sistema (RGB).
#[cfg(feature = "bench")]
pub fn shot(number: isize) -> Result<(usize, usize, Vec<u8>), &'static str> {
    ffi::shot::window(number)
}

/// Vuelca a `path` (PPM) la ventana tal como la compone el sistema, con sus capas de Core
/// Animation: lo que de verdad se ve. Un proceso puede capturar sus propias ventanas sin
/// permiso de grabación de pantalla.
#[cfg(feature = "bench")]
pub fn window_shot(window: &Window, path: &str) {
    let Some(number) = window_number(window) else { return };
    match ffi::shot::window(number) {
        Ok((w, h, rgb)) => {
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            out.extend_from_slice(&rgb);
            let _ = std::fs::write(path, out);
            eprintln!("shot: {w}x{h}");
        },
        Err(e) => eprintln!("shot: {e}"),
    }
}

/// Pruebas: una tecla (`t`, `c`, `l`, `escape`…, con `cmd`, `shift`, `alt` o `ctrl` separados por
/// `+`) como `NSEvent` a la ventana, por el mismo camino que una de verdad pero sin salir del
/// proceso.
#[cfg(feature = "bench")]
pub fn send_key(window: &Window, key: &str, mods: &str) {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::{NSPoint, NSString};
    let (code, chars): (u16, &str) = match key {
        "z" => (6, "z"),
        "s" => (1, "s"),
        "y" => (16, "y"),
        "tab" => (48, "\t"),
        "enter" => (36, "\r"),
        "up" => (126, "\u{f700}"),
        "down" => (125, "\u{f701}"),
        "space" => (49, " "),
        "t" => (17, "t"),
        "c" => (8, "c"),
        "l" => (37, "l"),
        "r" => (15, "r"),
        "w" => (13, "w"),
        "escape" => (53, "\u{1b}"),
        _ => return,
    };
    let mut flags = 0usize;
    for m in mods.split('+') {
        flags |= match m {
            "cmd" => 1 << 20,
            "shift" => 1 << 17,
            "alt" => 1 << 19,
            "ctrl" => 1 << 18,
            _ => 0,
        };
    }
    let Some(window) = ffi::appkit::view(window).and_then(|v| v.window()) else { return };
    let s = NSString::from_str(chars);
    let ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags(flags),
        0.0,
        window.windowNumber(),
        None,
        &s,
        &s,
        false,
        code,
    );
    if let Some(ev) = ev {
        window.sendEvent(&ev);
    }
}

/// Pruebas: un clic (pulsar y soltar) como `NSEvent` en el punto (`x`, `y`) de la ventana, desde
/// arriba a la izquierda: a diferencia de `click`, lo recibe la vista que haya ahí (una página).
#[cfg(feature = "bench")]
pub fn send_click(window: &Window, x: f64, y: f64) {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::NSPoint;
    let Some(view) = ffi::appkit::view(window) else { return };
    let Some(window) = view.window() else { return };
    let at = NSPoint::new(x, view.frame().size.height - y);
    for (kind, pressure) in [(NSEventType::LeftMouseDown, 1.0), (NSEventType::LeftMouseUp, 0.0)] {
        let ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NSEventModifierFlags(0),
            objc2_foundation::NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            0,
            1,
            pressure,
        );
        // Directo a la vista: `sendEvent` se come el primer clic de una ventana sin activar.
        let (Some(ev), Some(hit)) = (ev, view.hitTest(at)) else { return };
        match kind {
            NSEventType::LeftMouseDown => hit.mouseDown(&ev),
            _ => hit.mouseUp(&ev),
        }
    }
}

/// Pruebas: ¿se ve la ventana (no está tapada ni minimizada)?
#[cfg(feature = "bench")]
pub fn window_visible(window: &Window) -> Option<bool> {
    let w = ffi::appkit::view(window)?.window()?;
    Some(w.occlusionState().contains(objc2_app_kit::NSWindowOcclusionState::Visible))
}
