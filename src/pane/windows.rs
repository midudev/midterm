//! Perfiles nativos. Se resuelve una ruta explícita antes de entrar en ConPTY.
//! El argumento de WSL es un nombre de distribución, nunca una orden de la shell.
use std::collections::HashMap;
use std::io::{self, Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{OnResize, WindowSize};

use super::{bash_integration, shell_integration_files};

const POWERSHELL: &str = include_str!("../../assets/shell/midterm.ps1");

pub static SHELL: OnceLock<String> = OnceLock::new();

pub fn default_shell() -> String {
    if platform::which("pwsh.exe").is_some() {
        "pwsh".into()
    } else {
        "powershell".into()
    }
}

/// Solo los perfiles conocidos se pueden recuperar desde session.toml. Los
/// ejecutables personalizados se leen exclusivamente de config.toml o de la CLI.
pub fn restorable(shell: &str) -> bool {
    matches!(shell, "cmd" | "pwsh" | "powershell" | "git-bash" | "wsl")
        || shell.strip_prefix("wsl:").is_some_and(valid_distro)
}

fn valid_distro(s: &str) -> bool {
    !s.trim().is_empty() && !s.starts_with('-') && !s.contains(char::is_control)
}

pub fn resolve(shell: &str) -> io::Result<(PathBuf, String)> {
    let name = shell.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let system = platform::system32();
    let path = match name {
        "cmd" => Some(system.join("cmd.exe")),
        "powershell" => Some(system.join(r"WindowsPowerShell\v1.0\powershell.exe")),
        "git-bash" | "git bash" | "bash" => platform::git_bash(),
        "wsl" => Some(system.join("wsl.exe")),
        _ if name.starts_with("wsl:") && valid_distro(&shell[4..]) => Some(system.join("wsl.exe")),
        _ if name.starts_with("wsl:") => return Err(ErrorKind::InvalidInput.into()),
        _ => platform::which(shell),
    }
    .filter(|p| p.is_file() && p.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe")))
    .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("No se encuentra la shell {shell}")))?;
    let base = path.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    Ok((path, base))
}

fn args(
    shell: &str,
    name: &str,
    integration: bool,
    run: Option<&str>,
    env: &mut HashMap<String, String>,
) -> io::Result<Vec<String>> {
    let args = match name {
        "powershell" | "pwsh" if integration => {
            if let Some(cmd) = run {
                env.insert("MIDTERM_RUN".into(), cmd.to_owned());
            }
            vec!["-NoLogo".into(), "-NoExit".into(), "-Command".into(), POWERSHELL.into()]
        },
        "bash" if integration => {
            let script = shell_integration_files().ok_or_else(|| Error::other("midterm.bash"))?.bash;
            let args = bash_integration(&script, run, env);
            for name in ["ENV", "HISTFILE"] {
                if let Some(path) = env.get_mut(name) {
                    *path = path.replace('\\', "/");
                }
            }
            args
        },
        _ => {
            env.remove("MIDTERM_KEY");
            match name {
                "wsl" if shell.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("wsl:")) => {
                    let distro = &shell[4..];
                    if !valid_distro(distro) {
                        return Err(ErrorKind::InvalidInput.into());
                    }
                    vec!["--distribution".into(), distro.into()]
                },
                "bash" => vec!["--login".into(), "-i".into()],
                _ => Vec::new(),
            }
        },
    };
    Ok(args)
}

/// Construye un solo argumento para el intérprete activo, incluso si contiene
/// apóstrofos o saltos de línea. CMD expande % y ! dentro de comillas.
pub fn argument(shell: &str, text: &str) -> Option<String> {
    match shell {
        "pwsh" | "powershell" => {
            if text.contains(char::is_control) || text.contains(['‘', '’', '‚', '‛']) {
                Some(powershell_literal(text))
            } else {
                Some(format!("'{}'", text.replace('\'', "''")))
            }
        },
        "cmd" if !text.contains(['%', '!', '"']) && !text.contains(char::is_control) => Some(format!("\"{text}\"")),
        "bash" | "wsl" if !text.contains(char::is_control) => Some(crate::input::shell_quote(text)),
        _ => None,
    }
}

/// Un dato que no se vuelve a analizar como código, incluso al atravesar CMD.
pub fn powershell_literal(text: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let data = STANDARD.encode(text.as_bytes());
    format!("([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{data}')))")
}

pub fn path_argument(shell: &str, path: &Path) -> Option<String> {
    let path = path.to_str()?;
    match shell {
        "bash" => argument(shell, &path.replace('\\', "/")),
        "wsl" => {
            let path = path.replace('\\', "/");
            if let [drive, b':', b'/', ..] = path.as_bytes() {
                let drive = (*drive as char).to_ascii_lowercase();
                return argument(shell, &format!("/mnt/{drive}/{}", &path[3..]));
            }
            argument(shell, &path)
        },
        _ => argument(shell, path),
    }
}

pub fn cd_command(shell: &str, dir: &Path, cwd: Option<&Path>) -> Option<String> {
    if Some(dir) == cwd {
        return None;
    }
    let path = path_argument(shell, dir)?;
    let command = match shell {
        "pwsh" | "powershell" => "Set-Location -LiteralPath",
        "cmd" => "cd /d",
        "bash" | "wsl" => "cd --",
        _ => return None,
    };
    Some(format!("{command} {path}"))
}

pub type Directory = Arc<Mutex<PathBuf>>;
type Directories = HashMap<u32, Weak<Mutex<PathBuf>>>;

fn directories() -> &'static Mutex<Directories> {
    static DIRS: OnceLock<Mutex<Directories>> = OnceLock::new();
    DIRS.get_or_init(Default::default)
}

pub struct Pty {
    inner: ffi::win32::pty::Pty,
    pub directory: Directory,
    foreground: std::cell::Cell<Option<(Instant, Option<i32>)>>,
}

impl Pty {
    pub fn spawn(
        shell: &str,
        cwd: &Path,
        integration: bool,
        run: Option<&str>,
        mut env: HashMap<String, String>,
        size: WindowSize,
    ) -> io::Result<(Self, std::fs::File, std::fs::File, String)> {
        let (exe, name) = resolve(shell)?;
        let args = args(shell, &name, integration, run, &mut env)?;
        let (inner, reader, writer) = ffi::win32::pty::spawn(&exe, &args, cwd, &env, size.num_cols, size.num_lines)?;
        let directory = Arc::new(Mutex::new(cwd.to_owned()));
        directories().lock().unwrap().insert(inner.pid(), Arc::downgrade(&directory));
        let pty = Self { inner, directory, foreground: Default::default() };
        Ok((pty, reader, writer, name))
    }

    pub fn pid(&self) -> u32 {
        self.inner.pid()
    }

    // ConPTY no expone un grupo en primer plano como tcgetpgrp. Compartimos la
    // instantánea unos milisegundos para no enumerar procesos al pintar cada frame.
    pub fn foreground(&self) -> Option<i32> {
        if let Some((at, pid)) = self.foreground.get() {
            if at.elapsed() < Duration::from_millis(250) {
                return pid;
            }
        }
        let pid = ffi::proc::children(self.pid())
            .into_iter()
            .filter_map(|p| Some((p as i32, ffi::proc::info(p as i32)?)))
            .filter(|(_, i)| {
                !i.zombie && !matches!(i.name.to_ascii_lowercase().as_str(), "conhost.exe" | "openconsole.exe")
            })
            .max_by_key(|(_, i)| i.start_us)
            .map(|(p, _)| p);
        self.foreground.set(Some((Instant::now(), pid)));
        pid
    }
}

impl OnResize for Pty {
    fn on_resize(&mut self, size: WindowSize) {
        self.inner.resize(size.num_cols, size.num_lines);
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        directories().lock().unwrap().remove(&self.pid());
    }
}

/// Aprovecha la cadena que los paneles ya han calculado al leer la tabla.
pub fn ancestor_cwd(ancestors: &[u32]) -> Option<PathBuf> {
    let dir = {
        let map = directories().lock().unwrap();
        ancestors.iter().find_map(|pid| map.get(pid).and_then(Weak::upgrade))?
    };
    let path = dir.lock().unwrap().clone();
    Some(path)
}

pub fn process_cwd(mut pid: u32) -> Option<PathBuf> {
    // Solo se atribuyen carpetas de los paneles de esta instancia. Las órdenes
    // heredan la última carpeta que comunicó la shell en una marca autenticada.
    let mut prev_start = ffi::proc::info(pid as i32).map(|i| i.start_us).unwrap_or(0);
    for _ in 0..16 {
        let dir = directories().lock().unwrap().get(&pid).and_then(Weak::upgrade);
        if let Some(dir) = dir {
            return Some(dir.lock().unwrap().clone());
        }
        if pid == 0 || pid == std::process::id() {
            break;
        }
        let cur = ffi::proc::info(pid as i32)?;
        let parent = ffi::proc::info(cur.ppid as i32)?;
        if prev_start > 0 && parent.start_us > 0 && parent.start_us > prev_start {
            break;
        }
        prev_start = parent.start_us;
        pid = cur.ppid;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_match_the_selected_shell() {
        let path = Path::new(r"D:\a & b\it's [local]");
        assert_eq!(cd_command("pwsh", path, None).unwrap(), r"Set-Location -LiteralPath 'D:\a & b\it''s [local]'");
        assert_eq!(cd_command("cmd", path, None).unwrap(), r#"cd /d "D:\a & b\it's [local]""#);
        assert_eq!(cd_command("bash", path, None).unwrap(), r"cd -- 'D:/a & b/it'\''s [local]'");
        assert_eq!(cd_command("wsl", path, None).unwrap(), r"cd -- '/mnt/d/a & b/it'\''s [local]'");
        assert_eq!(cd_command("pwsh", path, Some(path)), None);
        assert!(argument("cmd", "%path%").is_none());
        assert!(argument("cmd", "\"& whoami").is_none());
        assert!(!argument("powershell", "line1\nline2").unwrap().contains('\n'));
    }

    #[test]
    fn wsl_selects_only_a_distribution() {
        let mut env = HashMap::from([("MIDTERM_KEY".into(), "private".into())]);
        assert_eq!(args("wsl:Ubuntu Dev", "wsl", true, None, &mut env).unwrap(), ["--distribution", "Ubuntu Dev"]);
        assert!(args("wsl:-e", "wsl", true, None, &mut env).is_err());
        assert!(!env.contains_key("MIDTERM_KEY"));
        assert!(restorable("wsl:Ubuntu Dev"));
        assert!(!restorable("wsl:--exec"));
        assert!(!restorable(r"C:\unknown.exe"));
    }

    /// La CI prepara una distribución efímera. En una máquina personal se pide
    /// explícitamente qué distribución usar y no se modifica su configuración.
    #[test]
    #[ignore = "requires MIDTERM_TEST_WSL_DISTRO"]
    fn wsl_conpty() {
        use std::io::{Read, Write};
        let distro = std::env::var("MIDTERM_TEST_WSL_DISTRO").unwrap();
        let shell = format!("wsl:{distro}");
        let (exe, name) = resolve(&shell).unwrap();
        let mut env = HashMap::new();
        let args = args(&shell, &name, true, None, &mut env).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let (pty, mut reader, mut writer) = ffi::win32::pty::spawn(&exe, &args, &cwd, &env, 100, 25).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 || tx.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let until = Instant::now() + Duration::from_secs(30);
        let mut output = String::new();
        let mut sent = false;
        while let Ok(chunk) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            let chunk = String::from_utf8_lossy(&chunk);
            if chunk.contains("\x1b[6n") {
                let _ = writer.write_all(b"\x1b[1;1R");
            }
            output.push_str(&chunk);
            // ConPTY puede sustituir el espacio final del prompt por CSI 1 C.
            if !sent && output.contains(['#', '$']) {
                writer.write_all(b"printf 'midterm-wsl-%s\\n' $((6*7))\r").unwrap();
                sent = true;
            }
            if output.contains("midterm-wsl-42") {
                break;
            }
        }
        drop(pty);
        assert!(output.contains("midterm-wsl-42"), "{output:?}");
    }

    fn interactive(shell: &str, command: &[u8]) {
        use std::io::{Read, Write};
        let (exe, name) = resolve(shell).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut env = HashMap::from([
            ("MIDTERM_KEY".to_owned(), "test_marker".into()),
            ("MIDTERM_TEST".to_owned(), "terminal-ready".into()),
            ("HOME".to_owned(), dir.path().to_string_lossy().to_string()),
        ]);
        let argv = if name == "bash" {
            let path = dir.path().join("midterm.bash");
            std::fs::write(&path, super::super::BASH_INTEGRATION).unwrap();
            let argv = bash_integration(&path, None, &mut env);
            *env.get_mut("ENV").unwrap() = path.to_string_lossy().replace('\\', "/");
            env.insert("HISTFILE".into(), "/dev/null".into());
            argv
        } else {
            let mut argv = args(shell, &name, true, None, &mut env).unwrap();
            argv.insert(0, "-NoProfile".into());
            argv
        };
        let (pty, mut reader, mut writer) = ffi::win32::pty::spawn(&exe, &argv, dir.path(), &env, 130, 28).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 || tx.send(bytes[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let until = Instant::now() + Duration::from_secs(30);
        let mut output = String::new();
        let mut sent = false;
        while let Ok(chunk) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            let chunk = String::from_utf8_lossy(&chunk);
            if chunk.contains("\x1b[6n") {
                let _ = writer.write_all(b"\x1b[1;1R");
            }
            output.push_str(&chunk);
            if !sent && (output.contains("133;B") || output.contains("> ") || output.contains("$ ")) {
                if name != "bash" {
                    writer.write_all(crate::input::clear_command(&name)).unwrap();
                }
                writer.write_all(command).unwrap();
                sent = true;
            }
            if output.contains("terminal-ready") {
                break;
            }
        }
        drop(pty);
        assert!(output.contains("terminal-ready"), "{shell}: {output:?}");
        assert!(output.contains("133;A;k=test_marker;cwd="), "{shell}: {output:?}");
        assert!(output.contains("133;C;k=test_marker;cmdline_url="), "{shell}: {output:?}");
    }

    #[test]
    fn windows_powershell_conpty() {
        interactive("powershell", b"Write-Output $env:MIDTERM_TEST\r");
    }

    #[test]
    fn powershell_core_conpty() {
        if platform::which("pwsh.exe").is_some() {
            interactive("pwsh", b"Write-Output $env:MIDTERM_TEST\r");
        }
    }

    #[test]
    fn git_bash_conpty() {
        if platform::git_bash().is_some() {
            interactive("git-bash", b"echo $MIDTERM_TEST\r");
        }
    }

    #[test]
    fn system_shells_are_absolute() {
        for shell in ["cmd", "powershell"] {
            let (path, name) = resolve(shell).unwrap();
            assert!(path.is_absolute());
            assert_eq!(name, shell);
        }
    }
}
