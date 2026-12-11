//! macOS: lo pregunta a AppKit, a Foundation y a CoreGraphics.

use std::time::Duration;

use winit::event_loop::EventLoopBuilder;
use winit::keyboard::ModifiersState;

use crate::pane::UserEvent;

mod coalition;

/// Lo de macOS al crear el bucle de eventos: sin el menú que pone winit (midterm tiene el suyo,
/// `menu`) y, salvo en las pruebas en segundo plano, al frente.
pub fn event_loop(builder: &mut EventLoopBuilder<UserEvent>, background: bool) {
    use winit::platform::macos::EventLoopBuilderExtMacOS;
    builder.with_default_menu(false);
    builder.with_activate_ignoring_other_apps(!background);
}

/// Al salir: lo que siga corriendo de los paneles (`nohup`, demonios de los agentes) dejaría la
/// app en el Dock «en segundo plano» aunque este proceso ya haya acabado (ver `coalition`).
pub fn close_leftovers(grace: Duration) {
    coalition::close(grace);
}

/// «Reducir movimiento» en Ajustes del Sistema › Accesibilidad › Pantalla.
pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// El idioma y la región del sistema (`es_ES`), de `AppleLocale` en las preferencias globales:
/// lo que da `defaults read -g AppleLocale`, pero sin lanzar un proceso (unos 7 ms en el hilo
/// principal al abrir la primera pestaña).
pub fn locale() -> Option<String> {
    use objc2_foundation::{NSString, NSUserDefaults};
    // Las preferencias de la app y, detrás, las globales (`-g`), donde está.
    let value = NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str("AppleLocale"));
    value.map(|s| s.to_string())
}

/// El nombre de esta máquina en la red (`MacBook-Pro.local`).
pub fn hostname() -> String {
    objc2_foundation::NSProcessInfo::processInfo().hostName().to_string()
}

/// Segundos desde la última vez que se usó el teclado o el ratón en esta sesión, en cualquier app.
pub fn idle_seconds() -> f64 {
    ffi::idle::seconds()
}

/// Se ha usado el teclado o el ratón en una ventana de midterm. macOS ya lo sabe por su cuenta.
pub fn touched() {}

/// Los modificadores tal como los entiende la app. En macOS, los de verdad: ⌘ es ⌘.
pub fn app_mods(mods: ModifiersState) -> ModifiersState {
    mods
}

/// Un atajo («⇧⌘T») para dibujarlo en teclas (`Ctx::keys`): en macOS, tal cual.
#[inline(always)]
pub fn key_caps(keys: &str) -> std::borrow::Cow<'_, str> {
    std::borrow::Cow::Borrowed(keys)
}

/// Un atajo («⇧⌘T») escrito como texto: en macOS, tal cual.
#[inline(always)]
pub fn key_label(keys: &str) -> std::borrow::Cow<'_, str> {
    std::borrow::Cow::Borrowed(keys)
}

/// La ruta con la que se registra midterm en los agentes (su servidor MCP), si es la app
/// instalada: la de dentro de un `.app`, no la de `target/` mientras se desarrolla.
pub fn installed_exe() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.to_str()?.contains(".app/Contents/MacOS/").then_some(exe)
}
