//! Qué agente (Claude Code, Codex, Antigravity…) se está ejecutando en un panel, para poner su
//! logo en la pestaña. Se mira el grupo de procesos en primer plano del PTY: primero su líder y,
//! si no es un agente (un `npx`, una tubería, un script que lo lanza…), el resto del grupo por
//! orden de creación. De cada proceso cuentan su ejecutable y sus argumentos, no el título.

use std::os::fd::AsFd;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
    Gemini,
    Copilot,
    OpenCode,
    Amp,
    /// Grok Build, que absorbió a Cursor Agent: el mismo `agent-host` responde a `grok` y a `agent`.
    Grok,
    Qwen,
    Kiro,
    /// Mistral Vibe.
    Vibe,
    Goose,
    Cline,
    Kimi,
    Junie,
    Kilo,
    /// MiniMax CLI (`mmx`).
    MiniMax,
    /// Pi, de Earendil.
    Pi,
    /// Hermes Agent, de Nous Research.
    Hermes,
    OpenClaw,
}

impl Agent {
    pub const ALL: [Agent; 20] = [
        Agent::Claude,
        Agent::Codex,
        Agent::Antigravity,
        Agent::Gemini,
        Agent::Copilot,
        Agent::OpenCode,
        Agent::Amp,
        Agent::Grok,
        Agent::Qwen,
        Agent::Kiro,
        Agent::Vibe,
        Agent::Goose,
        Agent::Cline,
        Agent::Kimi,
        Agent::Junie,
        Agent::Kilo,
        Agent::MiniMax,
        Agent::Pi,
        Agent::Hermes,
        Agent::OpenClaw,
    ];

    /// Agente de un ejecutable o script por su nombre (`claude`, `codex-aarch64-apple-darwin`,
    /// `/opt/homebrew/bin/gemini`…).
    fn from_program(path: &str) -> Option<Agent> {
        let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        let name = [".js", ".mjs", ".cjs", ".py", ".sh"].iter().find_map(|e| file.strip_suffix(e)).unwrap_or(&file);
        Some(match name {
            "claude" => Agent::Claude,
            "codex" => Agent::Codex,
            "agy" | "antigravity" => Agent::Antigravity,
            "gemini" => Agent::Gemini,
            "copilot" => Agent::Copilot,
            "opencode" => Agent::OpenCode,
            "amp" => Agent::Amp,
            // `cursor-agent` es el Cursor Agent de antes de pasar a ser Grok Build.
            "grok" | "cursor-agent" => Agent::Grok,
            "qwen" => Agent::Qwen,
            "kiro-cli" | "kiro-cli-chat" => Agent::Kiro,
            "vibe" => Agent::Vibe,
            "goose" => Agent::Goose,
            "cline" => Agent::Cline,
            "kimi" => Agent::Kimi,
            "junie" => Agent::Junie,
            "kilo" | "kilocode" => Agent::Kilo,
            "mmx" => Agent::MiniMax,
            // Pi se lanza siempre como `pi`: un `pi.py` es otra cosa (calcular π…).
            "pi" if file == "pi" => Agent::Pi,
            "hermes" | "hermes-agent" => Agent::Hermes,
            "openclaw" => Agent::OpenClaw,
            // Binarios con la plataforma o la versión en el nombre. Grok Build guarda el suyo como
            // `agent-host-2.0.15-macos-aarch64` y lo enlaza como `grok`, `agent` y `gork`.
            n if n == "agent-host" || n.starts_with("agent-host-") => Agent::Grok,
            n => match n.split_once('-')?.0 {
                "codex" => Agent::Codex,
                "grok" => Agent::Grok,
                _ => return None,
            },
        })
    }

    /// Clave para la caché de glifos: un carácter del plano privado 16 por logo y tamaño (los
    /// iconos usan el 15).
    pub fn cache_key(self, size: u32) -> char {
        char::from_u32(0x10_0000 + self as u32 * 0x800 + size.min(0x7FF)).unwrap_or('\u{10_0000}')
    }
}

/// Programas que ejecutan el script que les sigue: con ellos manda el nombre del script.
fn is_interpreter(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(name, "node" | "nodejs" | "bun" | "deno" | "ruby" | "perl" | "sh" | "bash" | "zsh" | "dash")
        || name.starts_with("python")
}

/// Agente de un proceso. `exec`: la ruta con la que se ejecutó; `argv`: sus argumentos (al menos
/// los primeros); `real`: el ejecutable con los enlaces resueltos.
fn agent_of(exec: &str, argv: &[String], real: &str) -> Option<Agent> {
    let arg0 = argv.first().map_or("", String::as_str);
    let mut names = vec![arg0, exec, real];
    if is_interpreter(exec) || is_interpreter(arg0) {
        if let Some(script) = argv.iter().skip(1).find(|a| !a.starts_with('-')) {
            names.push(script);
        }
    }
    // Instaladores que guardan cada versión aparte: …/claude/versions/2.1.3.
    let parts: Vec<&str> = real.split('/').collect();
    if let Some(i) = parts.iter().rposition(|&p| p == "versions").filter(|&i| i > 0) {
        names.push(parts[i - 1]);
    }
    let agent = names.into_iter().find_map(Agent::from_program)?;
    // `goose` también es una herramienta de migraciones de bases de datos (`goose up`…).
    if agent == Agent::Goose {
        let sub = argv.get(1).map(String::as_str);
        if !matches!(sub, None | Some("session" | "s" | "run" | "web" | "acp" | "recipe" | "term")) {
            return None;
        }
    }
    Some(agent)
}

/// Grupo de procesos que tiene el terminal (`fd`: el lado maestro del PTY).
pub fn foreground_pgid(fd: impl AsFd) -> Option<i32> {
    rustix::termios::tcgetpgrp(fd).ok().map(|p| p.as_raw_nonzero().get())
}

/// Agente que se ejecuta en el grupo de procesos `pgid`, si lo hay.
pub fn detect(pgid: i32) -> Option<Agent> {
    let mut pids = group(pgid);
    // El líder primero y después por orden de creación: así no cuentan los procesos que lanza
    // el agente (servidores MCP, otros agentes…).
    crate::sort::by_key(&mut pids, |&p| (p != pgid, p));
    pids.into_iter().take(32).find_map(|pid| {
        let (exec, argv) = proc_args(pid)?;
        agent_of(&exec, &argv, "").or_else(|| agent_of(&exec, &argv, &proc_path(pid).unwrap_or_default()))
    })
}

pub fn group(pgid: i32) -> Vec<i32> {
    let mut buf = ffi::proc::group(pgid);
    if !buf.contains(&pgid) {
        buf.push(pgid);
    }
    buf
}

fn proc_path(pid: i32) -> Option<String> {
    ffi::proc::path(pid)
}

/// Ruta con la que se ejecutó el proceso y sus primeros argumentos.
fn proc_args(pid: i32) -> Option<(String, Vec<String>)> {
    parse_procargs(&ffi::proc::args(pid, ffi::proc::arg_max())?)
}

/// `KERN_PROCARGS2`: argc (i32), la ruta del ejecutable, ceros de relleno y los argumentos
/// separados por ceros (y después el entorno).
fn parse_procargs(buf: &[u8]) -> Option<(String, Vec<String>)> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
    let rest = &buf[4..];
    let end = rest.iter().position(|&b| b == 0)?;
    let exec = String::from_utf8_lossy(&rest[..end]).into_owned();
    let rest = &rest[end..];
    let start = rest.iter().position(|&b| b != 0).unwrap_or(rest.len());
    let argv = rest[start..]
        .split(|&b| b == 0)
        .take(argc.clamp(0, 8) as usize)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    Some((exec, argv))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn recognizes_agents_by_executable_script_or_install_dir() {
        let home = "/Users/x/.local";
        // Binario nativo de Claude Code: el ejecutable real es un número de versión.
        let real = format!("{home}/share/claude/versions/2.1.325");
        assert_eq!(agent_of(&format!("{home}/bin/claude"), &args(&["claude"]), &real), Some(Agent::Claude));
        assert_eq!(agent_of("/x/2.1.3", &args(&["2.1.3"]), "/y/claude/versions/2.1.3"), Some(Agent::Claude));
        // Codex y Grok, con la plataforma o la versión en el nombre.
        let codex = "/n/vendor/aarch64-apple-darwin/codex/codex-aarch64-apple-darwin";
        assert_eq!(agent_of(codex, &args(&[codex]), codex), Some(Agent::Codex));
        let grok = "/Users/x/.grok/downloads/grok-1.0.77-macos-aarch64";
        assert_eq!(agent_of(&format!("{home}/bin/grok"), &args(&["grok"]), grok), Some(Agent::Grok));
        // Grok Build: `agent` (el nombre de Cursor Agent) y `grok` son el mismo `agent-host`.
        let host = "/Users/x/.grok/downloads/agent-host-2.0.15-macos-aarch64";
        assert_eq!(agent_of("/Users/x/.grok/bin/agent", &args(&["agent"]), host), Some(Agent::Grok));
        assert_eq!(agent_of("/Users/x/.grok/bin/agent", &args(&["agent"]), ""), None);
        // Scripts de node: cuenta el script, saltándose las opciones del intérprete.
        let node = "/opt/homebrew/bin/node";
        let gemini = args(&["node", "--max-old-space-size=8192", "/opt/homebrew/bin/gemini", "-y"]);
        assert_eq!(agent_of(node, &gemini, node), Some(Agent::Gemini));
        let cursor = args(&["/Users/x/.local/bin/cursor-agent", "--use-system-ca", "/v/index.js"]);
        assert_eq!(agent_of(node, &cursor, node), Some(Agent::Grok));
        let vibe = "/Users/x/.local/share/uv/tools/mistral-vibe/bin/python3";
        assert_eq!(agent_of(vibe, &args(&[vibe, "/Users/x/.local/bin/vibe"]), vibe), Some(Agent::Vibe));
        assert_eq!(agent_of("/Users/x/.local/bin/agy", &args(&["agy"]), ""), Some(Agent::Antigravity));
        // MiniMax CLI: un script de node (`mmx.mjs`) tras el enlace `mmx`.
        let mmx = args(&["node", "/Users/x/.local/share/fnm/aliases/default/bin/mmx", "text", "repl"]);
        assert_eq!(agent_of(node, &mmx, node), Some(Agent::MiniMax));
        let real =
            "/Users/x/.local/share/fnm/node-versions/v26.13.0/installation/lib/node_modules/mmx-cli/dist/mmx.mjs";
        assert_eq!(agent_of(node, &args(&["node", real]), node), Some(Agent::MiniMax));
        // Pi: su lanzador de sh acaba en node con el enlace de su versión; un `pi.py` no es Pi.
        let pi = args(&["node", "/Users/x/.pi/agent/install/releases/1.6.0/node_modules/.bin/pi"]);
        assert_eq!(agent_of(node, &pi, node), Some(Agent::Pi));
        assert_eq!(agent_of("/usr/bin/python3", &args(&["python3", "pi.py"]), "/usr/bin/python3"), None);
        // Hermes Agent, un script de Python en su entorno virtual; OpenClaw, uno de node.
        let python = "/Users/x/.hermes/hermes-agent/venv/bin/python3";
        assert_eq!(agent_of(python, &args(&[python, "/Users/x/.local/bin/hermes"]), python), Some(Agent::Hermes));
        let claw = args(&["node", "/opt/homebrew/lib/node_modules/openclaw/openclaw.mjs", "tui"]);
        assert_eq!(agent_of(node, &claw, node), Some(Agent::OpenClaw));
        // Un editor o un `cat` con el nombre de un agente como argumento no lo son.
        assert_eq!(agent_of("/usr/bin/vim", &args(&["vim", "claude"]), "/usr/bin/vim"), None);
        assert_eq!(agent_of("/bin/cat", &args(&["cat", "codex.js"]), "/bin/cat"), None);
        assert_eq!(agent_of(node, &args(&["node", "/x/server.mjs"]), "/Users/x/.nvm/versions/node/v22/bin/node"), None);
        // goose el agente sí; goose el de las migraciones, no.
        assert_eq!(agent_of("/b/goose", &args(&["goose", "session"]), ""), Some(Agent::Goose));
        assert_eq!(agent_of("/b/goose", &args(&["goose"]), ""), Some(Agent::Goose));
        assert_eq!(agent_of("/b/goose", &args(&["goose", "postgres", "dsn", "up"]), ""), None);
        assert_ne!(Agent::Claude.cache_key(28), Agent::Codex.cache_key(28));
    }

    #[test]
    fn parses_kernel_process_arguments() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/usr/local/bin/claude\0\0\0\0claude\0--resume\0HOME=/x\0");
        let (exec, argv) = parse_procargs(&buf).unwrap();
        assert_eq!(exec, "/usr/local/bin/claude");
        assert_eq!(argv, ["claude", "--resume"]);
        assert_eq!(parse_procargs(&[1, 0]), None);
        // El propio proceso de los tests.
        let me = std::process::id() as i32;
        let (exec, argv) = proc_args(me).unwrap();
        let real = proc_path(me).unwrap();
        assert!(!argv.is_empty() && real.ends_with(exec.rsplit('/').next().unwrap()), "{exec} {real}");
        let pgid = rustix::process::getpgrp().as_raw_nonzero().get();
        assert!(group(pgid).contains(&me));
    }

    /// De principio a fin, como en un panel: un zsh en un PTY lanza un "agente" en primer plano.
    #[test]
    fn detects_the_foreground_agent_of_a_pty() {
        use alacritty_terminal::event::WindowSize;
        use alacritty_terminal::tty::{self, Shell};
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};

        let opts = tty::Options {
            shell: Some(Shell::new("/bin/zsh".into(), vec!["-f".into(), "-i".into()])),
            ..Default::default()
        };
        let size = WindowSize { num_lines: 24, num_cols: 80, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&opts, size, 0).unwrap();
        let fd = pty.file();
        let shell = pty.child().id() as i32;
        // Al terminar (también si falla) se mata la shell: si no, soltar el PTY espera a que acabe.
        struct Kill(i32);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = rustix::process::Pid::from_raw(self.0)
                    .map(|p| rustix::process::kill_process(p, rustix::process::Signal::KILL));
            }
        }
        let _kill = Kill(shell);
        // Lo que se escribe antes de que zsh muestre el prompt se pierde: se espera a su salida.
        let mut out = [0u8; 4096];
        let until = Instant::now() + Duration::from_secs(5);
        while pty.file().read(&mut out).map_or(true, |n| n == 0) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        // zsh no cede el terminal hasta que se lee lo que ha escrito, como hace el hilo lector.
        let wait = |want: Option<Agent>| {
            let until = Instant::now() + Duration::from_secs(5);
            let mut out = [0u8; 4096];
            loop {
                let _ = pty.file().read(&mut out);
                let got = foreground_pgid(fd).filter(|&g| g != shell).and_then(detect);
                if got == want || Instant::now() > until {
                    return got;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        assert_eq!(wait(None), None);
        pty.file().write_all(b"(exec -a codex /bin/sleep 3)\n").unwrap();
        assert_eq!(wait(Some(Agent::Codex)), Some(Agent::Codex));
        let group = rustix::process::Pid::from_raw(foreground_pgid(fd).unwrap()).unwrap();
        rustix::process::kill_process_group(group, rustix::process::Signal::KILL).unwrap();
        assert_eq!(wait(None), None);
    }
}
