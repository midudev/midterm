//! Prueba de extremo a extremo de la CSP de los servidores locales con `WKWebView` real (ver
//! `local_csp/macos.rs`). Solo existe en macOS: en los demás sistemas no hace nada.

#[cfg(target_os = "macos")]
#[path = "local_csp/macos.rs"]
mod macos;

fn main() {
    #[cfg(target_os = "macos")]
    macos::main();
}
