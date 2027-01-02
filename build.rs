//! Da a `env!("MIDTERM_VERSION")` la versión de `[package.metadata]`. Si fuera la del paquete, rustc
//! cambiaría el identificador de todo el crate en cada release y no reutilizaría nada de lo compilado.

fn main() {
    println!("cargo::rerun-if-changed=Cargo.toml");
    let manifest = std::fs::read_to_string("Cargo.toml").expect("Cargo.toml");
    let version = manifest
        .lines()
        .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        .expect("la versión de Cargo.toml");
    println!("cargo::rustc-env=MIDTERM_VERSION={version}");
}
