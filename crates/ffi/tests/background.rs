//! En macOS `background` necesita `fork`. Si coincide con la inicialización de
//! Foundation en otro hilo, el hijo puede abortar antes de `exec`. Un binario
//! independiente permite probarlo sin serializar las demás pruebas de FFI.

#[test]
fn background_children_still_run() {
    #[cfg(unix)]
    let mut cmd = std::process::Command::new("true");
    #[cfg(windows)]
    let mut cmd = std::process::Command::new("cmd.exe");
    #[cfg(windows)]
    cmd.args(["/d", "/c", "exit 0"]);
    ffi::proc::background(&mut cmd, Some(10));
    let status = cmd.status().unwrap();
    assert!(status.success(), "{status:?}");
}
