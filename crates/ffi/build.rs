//! Compiles the only Objective-C file: Rust cannot catch its exceptions.

fn main() {
    println!("cargo:rerun-if-changed=src/tap.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new().file("src/tap.m").flag("-fobjc-arc").compile("midterm_tap");
    }
}
