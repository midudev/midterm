//! On macOS `background` needs `fork`. If it overlaps with Foundation
//! initialization on another thread, the child may abort before `exec`. A separate
//! binary lets us test it without serializing the rest of the FFI tests.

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
