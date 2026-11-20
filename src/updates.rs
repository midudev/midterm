//! Agentes al día: cada pocas horas, en un hilo aparte, se lanza la orden con la que cada agente
//! instalado se actualiza a sí mismo (`claude update`, `codex update`…), uno detrás de otro y con
//! la prioridad de segundo plano de macOS. Cada agente sabe cómo se instaló (su instalador, npm,
//! Homebrew…), así que midterm no tiene que averiguarlo.
//!
//! Lo que dice cada orden queda en `agent-updates.log` (en la carpeta de datos), que hace también
//! de marca de tiempo: reiniciar la app o tener varias abiertas no repite la ronda.

use std::fs::File;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, Config};

/// Cada cuánto se buscan versiones nuevas.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Cada cuánto se mira si toca (y si la opción sigue encendida).
const CHECK: Duration = Duration::from_secs(60 * 60);
/// Espera tras abrir la app antes de la primera vez, para no competir con el arranque.
const FIRST: Duration = Duration::from_secs(60);
/// Plazo de cada orden: alguna baja más de 200 MB.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Ejecutable y argumentos con los que se actualiza cada agente (de su `--help`). No están los
/// que no tienen orden propia: Gemini y Qwen se actualizan solos al abrirse.
const UPDATERS: &[(&str, &[&str])] = &[
    ("claude", &["update"]),
    ("codex", &["update"]),
    ("grok", &["update"]),
    ("agy", &["update"]),
    ("cursor-agent", &["update"]),
    ("copilot", &["update"]),
    ("opencode", &["upgrade"]),
    ("junie", &["update"]),
    ("kimi", &["update", "--yes"]),
    ("amp", &["update"]),
    ("goose", &["update"]),
];

fn log_path() -> PathBuf {
    config::data_dir().join("agent-updates.log")
}

/// Pone en marcha el hilo. En el banco de pruebas no: allí no se toca lo instalado.
pub fn start() {
    if cfg!(feature = "bench") {
        return;
    }
    let _ = std::thread::Builder::new().name("agent-updates".into()).spawn(|| {
        std::thread::sleep(FIRST);
        loop {
            let log = log_path();
            if Config::load().0.update_agents && due(&log, SystemTime::now()) {
                run(&log);
            }
            std::thread::sleep(CHECK);
        }
    });
}

/// ¿Ha pasado `EVERY` desde la última ronda (la última vez que se escribió el registro)?
fn due(log: &Path, now: SystemTime) -> bool {
    let last = std::fs::metadata(log).and_then(|m| m.modified()).ok();
    last.is_none_or(|t| now.duration_since(t).unwrap_or_default() >= EVERY)
}

/// Una ronda: actualiza, de uno en uno, los agentes que estén instalados.
fn run(log: &Path) {
    let _ = std::fs::create_dir_all(config::data_dir());
    let Ok(mut out) = File::create(log) else { return };
    let dirs = crate::home::bin_dirs();
    // La app abierta desde el Dock no tiene el PATH de la shell, y hay órdenes que tiran de npm,
    // brew o curl.
    let mut path = dirs.clone();
    path.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
    let path = std::env::join_paths(path).unwrap_or_default();
    for (bin, args) in UPDATERS {
        let Some(exe) = dirs.iter().map(|d| d.join(bin)).find(|p| p.is_absolute() && crate::home::is_exec(p)) else {
            continue;
        };
        let _ = writeln!(out, "$ {bin} {}", args.join(" "));
        let start = Instant::now();
        let status = update(&exe, args, &path, &out);
        let _ = writeln!(out, "→ {status} ({} s)\n", start.elapsed().as_secs());
    }
}

/// Lanza una orden con su salida al registro y espera a que acabe (o al plazo).
fn update(exe: &Path, args: &[&str], path: &std::ffi::OsStr, out: &File) -> String {
    let (Ok(stdout), Ok(stderr)) = (out.try_clone(), out.try_clone()) else {
        return "no se pudo abrir el registro".into();
    };
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(config::home_dir())
        .env("PATH", path)
        // Sin terminal ni entrada: ninguna puede pararse a preguntar.
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0);
    // SAFETY: después del fork solo se llama a setpriority, que es seguro en ese punto.
    unsafe {
        cmd.pre_exec(|| {
            // Prioridad de segundo plano de macOS (CPU, disco y red al mínimo) y, por si lo que
            // lance no la hereda, también la de siempre.
            libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG);
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            Ok(())
        });
    }
    let Ok(mut child) = cmd.spawn() else { return "no se pudo lanzar".into() };
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.to_string(),
            Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            Err(_) => break,
        }
    }
    // SAFETY: el hijo tiene su propio grupo y aún no se ha recogido, así que su ID no se ha
    // podido reutilizar.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.wait();
    "cortada por tardar demasiado".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_after_every() {
        let dir = std::env::temp_dir().join(format!("midterm-updates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("agent-updates.log");
        let now = SystemTime::now();
        assert!(due(&log, now), "sin registro toca");
        std::fs::write(&log, "").unwrap();
        assert!(!due(&log, now + EVERY - Duration::from_secs(60)));
        assert!(due(&log, now + EVERY + Duration::from_secs(1)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Actualiza de verdad los agentes instalados: `cargo test updates::tests::real -- --ignored`.
    #[test]
    #[ignore]
    fn real() {
        let log = std::env::temp_dir().join("midterm-agent-updates.log");
        run(&log);
        println!("{}", std::fs::read_to_string(&log).unwrap());
    }
}
