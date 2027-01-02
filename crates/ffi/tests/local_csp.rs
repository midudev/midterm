//! End-to-end test for local server CSP handling with a real `WKWebView` (see
//! `local_csp/macos.rs`). Only runs on macOS; does nothing on other platforms.

#[cfg(target_os = "macos")]
#[path = "local_csp/macos.rs"]
mod macos;

fn main() {
    #[cfg(target_os = "macos")]
    macos::main();
}
