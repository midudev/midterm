//! Si se activa la integración, midterm registra `midterm mcp` (ver `mcp`) como
//! servidor MCP en cada agente instalado que sepa añadir uno desde su línea de órdenes
//! (`claude mcp add`…), para el usuario y no para un proyecto.
//!
//! Se hace una vez por agente, en un hilo aparte y con la prioridad de segundo plano de macOS. Lo
//! hecho queda en `mcp-agents.json` (en la carpeta de datos): agente → ruta registrada. Un agente
//! apuntado no se vuelve a tocar aunque ya no tenga el servidor (si lo has quitado tú, se respeta),
//! salvo que cambie la ruta de la app (la has movido). Lo que dice cada orden queda en
//! `mcp-agents.log`. Solo lo hace la app instalada (un `.app`): `cargo run` y el banco no tocan
//! la configuración de los agentes.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use winit::event_loop::EventLoopProxy;

use crate::agents::Agent;
use crate::config;
use crate::pane::UserEvent;

/// Nombre del servidor en cada agente (sus herramientas salen como `mcp__midterm__…`).
const NAME: &str = "midterm";
/// Espera tras abrir la app, para no competir con el arranque.
const FIRST: Duration = Duration::from_secs(3);
/// Plazo de cada orden.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Cómo se añade (y se quita) un servidor en cada agente, de su `--help`. Tras el nombre va
/// `-- <ruta> mcp`, que todos entienden.
struct Setup {
    bin: &'static str,
    agent: Agent,
    add: &'static [&'static str],
    /// Para quitar lo que hubiera con ese nombre antes de añadirlo (opencode no tiene).
    remove: Option<&'static [&'static str]>,
}

const AGENTS: &[Setup] = &[
    Setup {
        bin: "claude",
        agent: Agent::Claude,
        add: &["mcp", "add", "--scope", "user"],
        remove: Some(&["mcp", "remove", "--scope", "user"]),
    },
    Setup { bin: "codex", agent: Agent::Codex, add: &["mcp", "add"], remove: Some(&["mcp", "remove"]) },
    Setup {
        bin: "grok",
        agent: Agent::Grok,
        add: &["mcp", "add", "--scope", "user"],
        remove: Some(&["mcp", "remove", "--scope", "user"]),
    },
    Setup { bin: "agy", agent: Agent::Antigravity, add: &["mcp", "add"], remove: Some(&["mcp", "remove"]) },
    Setup { bin: "copilot", agent: Agent::Copilot, add: &["mcp", "add"], remove: Some(&["mcp", "remove"]) },
    Setup { bin: "opencode", agent: Agent::OpenCode, add: &["mcp", "add", "--global"], remove: None },
    Setup { bin: "pi", agent: Agent::Pi, add: &["mcp", "add"], remove: Some(&["mcp", "remove"]) },
];

fn state_path() -> PathBuf {
    config::data_dir().join("mcp-agents.json")
}

/// Pone en marcha el registro, si hace falta. Al terminar avisa a la App de a qué agentes se ha
/// conectado (para decírtelo).
pub fn start(proxy: EventLoopProxy<UserEvent>) {
    if cfg!(feature = "bench") {
        return;
    }
    let Some(exe) = crate::os::installed_exe() else { return };
    let _ = std::thread::Builder::new().name("mcp-setup".into()).spawn(move || {
        std::thread::sleep(FIRST);
        let Some(_lock) = crate::os::profile_lock("mcp-agents.lock") else { return };
        let enabled = || crate::mcp::socket_path().is_some() && config::Config::load().0.agent_tools;
        if !enabled() {
            return;
        }
        let added = register(&exe, enabled);
        if !added.is_empty() {
            let _ = proxy.send_event(UserEvent::McpConnected(added));
        }
    });
}

/// Hay que (re)registrar el agente: nunca se hizo o se hizo con otra ruta.
fn needs(done: &BTreeMap<String, String>, bin: &str, exe: &str) -> bool {
    done.get(bin).map(String::as_str) != Some(exe)
}

/// Argumentos de `add` o `remove` para el servidor de midterm.
fn args<'a>(base: &[&'a str], exe: Option<&'a str>) -> Vec<&'a str> {
    let mut v = base.to_vec();
    v.push(NAME);
    if let Some(exe) = exe {
        v.extend(["--", exe, "mcp"]);
    }
    v
}

/// Registra midterm en los agentes instalados que lo necesiten; devuelve a cuáles.
fn register(exe: &Path, enabled: impl Fn() -> bool) -> Vec<Agent> {
    let Some(exe) = exe.to_str() else { return Vec::new() };
    let state = state_path();
    let mut done: BTreeMap<String, String> =
        std::fs::read_to_string(&state).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let dirs = crate::home::bin_dirs();
    // La app abierta desde el Dock no tiene el PATH de la shell (y hay agentes que son scripts
    // de node o de bash).
    let path = crate::home::agent_path(&dirs);
    let mut log: Option<File> = None;
    let mut added = Vec::new();
    for a in AGENTS {
        if !needs(&done, a.bin, exe) {
            continue;
        }
        let Some(bin) = crate::home::find_bin(&dirs, a.bin) else {
            continue;
        };
        if !enabled() {
            break;
        }
        if log.is_none() {
            let dir = config::data_dir();
            let _ = crate::os::private_dir().create(&dir);
            let mut opts = crate::os::private_file();
            opts.create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.custom_flags(libc::O_NOFOLLOW);
            }
            log = opts.open(dir.join("mcp-agents.log")).ok();
        }
        let Some(out) = log.as_ref() else { break };
        // Al configurar por primera vez no borrar servidores homónimos del usuario.
        if let Some(remove) = a.remove.filter(|_| done.contains_key(a.bin)) {
            run(&bin, &args(remove, None), &path, out);
        }
        if run(&bin, &args(a.add, Some(exe)), &path, out) {
            done.insert(a.bin.to_string(), exe.to_string());
            added.push(a.agent);
        }
    }
    if !added.is_empty() {
        if let Ok(json) = serde_json::to_string_pretty(&done) {
            if let Some(dir) = state.parent() {
                let _ = crate::os::private_dir().create(dir);
                if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(dir) {
                    if tmp.write_all(json.as_bytes()).is_ok() {
                        let _ = tmp.persist(&state);
                    }
                }
            }
        }
    }
    added
}

/// Lanza una orden con su salida al registro y espera a que acabe (o al plazo). true si va bien.
fn run(exe: &Path, args: &[&str], path: &std::ffi::OsStr, mut out: &File) -> bool {
    let _ = writeln!(out, "$ {} {}", exe.display(), args.join(" "));
    let (Ok(stdout), Ok(stderr)) = (out.try_clone(), out.try_clone()) else { return false };
    let mut cmd = crate::os::command(exe);
    cmd.args(args)
        .current_dir(config::home_dir())
        .env("PATH", path)
        .env("NO_COLOR", "1")
        // Sin terminal ni entrada: ninguna puede pararse a preguntar.
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    // Prioridad de segundo plano de macOS (CPU, disco y red al mínimo).
    ffi::proc::background(&mut cmd, None);
    let Ok((mut child, group)) = crate::os::ChildGroup::spawn(&mut cmd) else {
        let _ = writeln!(out, "→ no se pudo lanzar\n");
        return false;
    };
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = writeln!(out, "→ {status}\n");
                return status.success();
            },
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    // El hijo tiene su propio grupo y aún no se ha recogido, así que su ID no se ha podido
    // reutilizar.
    group.terminate(&mut child);
    let _ = writeln!(out, "→ cortada por tardar demasiado\n");
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_per_agent_and_path() {
        let mut done = BTreeMap::new();
        assert!(needs(&done, "claude", "/Applications/Midterm.app/Contents/MacOS/midterm"));
        done.insert("claude".to_string(), "/Applications/Midterm.app/Contents/MacOS/midterm".to_string());
        assert!(!needs(&done, "claude", "/Applications/Midterm.app/Contents/MacOS/midterm"));
        // La app se ha movido: se vuelve a registrar.
        assert!(needs(&done, "claude", "/Users/x/Applications/Midterm.app/Contents/MacOS/midterm"));
        assert!(needs(&done, "codex", "/Applications/Midterm.app/Contents/MacOS/midterm"));
    }

    #[test]
    fn command_lines() {
        let claude = &AGENTS[0];
        assert_eq!(
            args(claude.add, Some("/A/midterm")),
            ["mcp", "add", "--scope", "user", "midterm", "--", "/A/midterm", "mcp"]
        );
        assert_eq!(args(claude.remove.unwrap(), None), ["mcp", "remove", "--scope", "user", "midterm"]);
    }

    /// Registra de verdad en los agentes instalados, con un HOME de usar y tirar:
    /// `HOME=$(mktemp -d) cargo test mcpsetup::tests::real -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real() {
        let home = std::env::var("HOME").unwrap();
        assert!(home.contains("/T/") || home.starts_with("/tmp") || home.contains("/tmp/"), "HOME de usar y tirar");
        let added = register(Path::new("/Applications/Midterm.app/Contents/MacOS/midterm"), || true);
        println!("{added:?}\n{}", std::fs::read_to_string(config::data_dir().join("mcp-agents.log")).unwrap());
        assert!(register(Path::new("/Applications/Midterm.app/Contents/MacOS/midterm"), || true).is_empty(), "solo una vez");
    }
}
