//! Verifies what a page cannot do to the browser view, using a real `WKWebView` in a window
//! (see `web_view/macos.rs`). Only runs on macOS; does nothing on other platforms.

#[cfg(target_os = "macos")]
#[path = "web_view/macos.rs"]
mod macos;

fn main() {
    #[cfg(target_os = "macos")]
    macos::main();
}
