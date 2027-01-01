//! Linux y Windows: la ventana con las decoraciones del escritorio (en Wayland sin ellas, las que dibuja
//! winit). No hay botones que colocar ni animaciones que quitar.

use winit::window::{Window, WindowAttributes};

use crate::config::Config;

/// El nombre con el que el escritorio agrupa las ventanas y busca su icono (`midterm.desktop`).
#[cfg(target_os = "linux")]
const APP_ID: &str = "midterm";

#[cfg(target_os = "linux")]
pub fn window_attrs(attrs: WindowAttributes, _cfg: &Config) -> WindowAttributes {
    use winit::platform::wayland::WindowAttributesExtWayland;
    use winit::platform::x11::WindowAttributesExtX11;
    let attrs = WindowAttributesExtWayland::with_name(attrs, APP_ID, "");
    WindowAttributesExtX11::with_name(attrs, APP_ID, APP_ID)
}

#[cfg(windows)]
pub fn window_attrs(attrs: WindowAttributes, _cfg: &Config) -> WindowAttributes {
    use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
    let icon = winit::window::Icon::from_resource(1, None).ok();
    attrs.with_class_name("Midterm").with_taskbar_icon(icon.clone()).with_window_icon(icon)
}

pub fn apply_config(_window: &Window, _cfg: &Config) {}

pub fn center_window_buttons(_window: &Window, _bar_h: f32) {}

pub fn toggle_zoom(window: &Window) {
    window.set_maximized(!window.is_maximized());
}

pub fn set_window_animation(_window: &Window) {}

pub fn show_window(window: &Window, _active: bool) {
    window.set_visible(true);
}

pub fn keep_window_still(_window: &Window) {}

pub fn titlebar_double_click(window: &Window) {
    toggle_zoom(window);
}

pub fn mouse_in_window(_window: &Window) -> Option<(f32, f32)> {
    None
}

/// Pruebas: sin capturas de la ventana compuesta (`pixels` vale: lo pinta midterm).
#[cfg(feature = "bench")]
pub fn window_number(_window: &Window) -> Option<isize> {
    None
}

#[cfg(feature = "bench")]
pub fn shot(_number: isize) -> Result<(usize, usize, Vec<u8>), &'static str> {
    Err("no disponible en este sistema")
}

#[cfg(feature = "bench")]
pub fn window_shot(_window: &Window, _path: &str) {
    eprintln!("shot: no disponible en este sistema (usa pixels)");
}

/// Pruebas: las teclas se mandan desde fuera (`xdotool`, `wtype`).
#[cfg(feature = "bench")]
pub fn send_key(_window: &Window, _key: &str, _mods: &str) {
    eprintln!("webkey: no disponible en este sistema");
}

#[cfg(feature = "bench")]
pub fn send_click(_window: &Window, _x: f64, _y: f64) {
    eprintln!("webclick: no disponible en este sistema");
}

#[cfg(feature = "bench")]
pub fn window_visible(_window: &Window) -> Option<bool> {
    None
}
