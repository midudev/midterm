//! Lo que una página no puede hacer con la vista del navegador, con un `WKWebView` real en una
//! ventana (ver `web_view/macos.rs`). Solo existe en macOS: en los demás sistemas no hace nada.

#[cfg(target_os = "macos")]
#[path = "web_view/macos.rs"]
mod macos;

fn main() {
    #[cfg(target_os = "macos")]
    macos::main();
}
