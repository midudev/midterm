//! Portapapeles del sistema (pbcopy/pbpaste en macOS; xclip/wl-copy en Linux si existen).

use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Default)]
pub struct Clipboard {
    fallback: String,
}

impl Clipboard {
    pub fn set(&mut self, text: &str) {
        self.fallback = text.to_string();
        let cmds: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
            &[("pbcopy", &[])]
        } else {
            &[("wl-copy", &[]), ("xclip", &["-selection", "clipboard", "-i"])]
        };
        for (cmd, args) in cmds {
            if let Ok(mut child) =
                Command::new(cmd).args(*args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                let _ = child.wait();
                return;
            }
        }
    }

    pub fn get(&mut self) -> String {
        let cmds: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
            &[("pbpaste", &[])]
        } else {
            &[("wl-paste", &["-n"]), ("xclip", &["-selection", "clipboard", "-o"])]
        };
        for (cmd, args) in cmds {
            if let Ok(out) = Command::new(cmd).args(*args).stderr(Stdio::null()).output() {
                if out.status.success() {
                    return String::from_utf8_lossy(&out.stdout).into_owned();
                }
            }
        }
        self.fallback.clone()
    }
}

/// Abre una URL o un fichero con la aplicación por defecto.
pub fn open(target: &str) {
    let cmd = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = Command::new(cmd).arg(target).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}
