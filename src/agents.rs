//! Qué agente (Claude Code, Codex, Antigravity…) se está ejecutando en un panel, para poner su
//! logo en la pestaña. Se mira el grupo de procesos en primer plano del PTY: primero su líder y,
//! si no es un agente (un `npx`, una tubería, un script que lo lanza…), el resto del grupo por
//! orden de creación. De cada proceso cuentan su ejecutable y sus argumentos, no el título.

use std::os::fd::RawFd;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
    Gemini,
    Copilot,
    Cursor,
    OpenCode,
    Amp,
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
}

impl Agent {
    #[cfg(test)]
    pub const ALL: [Agent; 17] = [
        Agent::Claude,
        Agent::Codex,
        Agent::Antigravity,
        Agent::Gemini,
        Agent::Copilot,
        Agent::Cursor,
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
    ];

    /// Agente de un ejecutable o script por su nombre (`claude`, `codex-aarch64-apple-darwin`,
    /// `/opt/homebrew/bin/gemini`…).
    fn from_program(path: &str) -> Option<Agent> {
        let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        let name = [".js", ".mjs", ".cjs", ".py", ".sh"].iter().find_map(|e| name.strip_suffix(e)).unwrap_or(&name);
        Some(match name {
            "claude" => Agent::Claude,
            "codex" => Agent::Codex,
            "agy" | "antigravity" => Agent::Antigravity,
            "gemini" => Agent::Gemini,
            "copilot" => Agent::Copilot,
            "cursor-agent" => Agent::Cursor,
            "opencode" => Agent::OpenCode,
            "amp" => Agent::Amp,
            "grok" => Agent::Grok,
            "qwen" => Agent::Qwen,
            "kiro-cli" | "kiro-cli-chat" => Agent::Kiro,
            "vibe" => Agent::Vibe,
            "goose" => Agent::Goose,
            "cline" => Agent::Cline,
            "kimi" => Agent::Kimi,
            "junie" => Agent::Junie,
            "kilo" | "kilocode" => Agent::Kilo,
            // Binarios con la plataforma o la versión en el nombre.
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
pub fn foreground_pgid(fd: RawFd) -> Option<i32> {
    let pgid = unsafe { libc::tcgetpgrp(fd) };
    (pgid > 0).then_some(pgid)
}

/// Agente que se ejecuta en el grupo de procesos `pgid`, si lo hay.
pub fn detect(pgid: i32) -> Option<Agent> {
    let mut pids = group(pgid);
    // El líder primero y después por orden de creación: así no cuentan los procesos que lanza
    // el agente (servidores MCP, otros agentes…).
    crate::sort::by_key(&mut pids, |&p| (p != pgid, p));
    pids.into_iter().take(32).find_map(|pid| {
        let (exec, argv) = proc_args(pid)?;
        agent_of(&exec, &argv, &proc_path(pid).unwrap_or_default())
    })
}

pub fn group(pgid: i32) -> Vec<i32> {
    let mut buf = vec![0 as libc::pid_t; 256];
    let bytes = (buf.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
    let n = unsafe { libc::proc_listpgrppids(pgid, buf.as_mut_ptr().cast(), bytes) };
    buf.truncate(n.clamp(0, 256) as usize);
    buf.retain(|&p| p > 0);
    if !buf.contains(&pgid) {
        buf.push(pgid);
    }
    buf
}

fn proc_path(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// Tamaño máximo de los argumentos de un proceso (lo que pide `KERN_PROCARGS2`).
fn arg_max() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| {
        let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        let mut max: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        let r = unsafe {
            libc::sysctl(mib.as_mut_ptr(), 2, (&mut max as *mut libc::c_int).cast(), &mut size, std::ptr::null_mut(), 0)
        };
        if r == 0 && max > 0 {
            max as usize
        } else {
            1 << 20
        }
    })
}

/// Ruta con la que se ejecutó el proceso y sus primeros argumentos.
fn proc_args(pid: i32) -> Option<(String, Vec<String>)> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // Reservada a ceros: el sistema no da memoria real hasta que el núcleo escribe en ella.
    let mut buf = vec![0u8; arg_max()];
    let mut size = buf.len();
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
    if r != 0 {
        return None;
    }
    parse_procargs(&buf[..size.min(buf.len())])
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
        // Scripts de node: cuenta el script, saltándose las opciones del intérprete.
        let node = "/opt/homebrew/bin/node";
        let gemini = args(&["node", "--max-old-space-size=8192", "/opt/homebrew/bin/gemini", "-y"]);
        assert_eq!(agent_of(node, &gemini, node), Some(Agent::Gemini));
        let cursor = args(&["/Users/x/.local/bin/cursor-agent", "--use-system-ca", "/v/index.js"]);
        assert_eq!(agent_of(node, &cursor, node), Some(Agent::Cursor));
        let vibe = "/Users/x/.local/share/uv/tools/mistral-vibe/bin/python3";
        assert_eq!(agent_of(vibe, &args(&[vibe, "/Users/x/.local/bin/vibe"]), vibe), Some(Agent::Vibe));
        assert_eq!(agent_of("/Users/x/.local/bin/agy", &args(&["agy"]), ""), Some(Agent::Antigravity));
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
        let pgid = unsafe { libc::getpgrp() };
        assert!(group(pgid).contains(&me));
    }

    /// De principio a fin, como en un panel: un zsh en un PTY lanza un "agente" en primer plano.
    #[test]
    fn detects_the_foreground_agent_of_a_pty() {
        use alacritty_terminal::event::WindowSize;
        use alacritty_terminal::tty::{self, Shell};
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        use std::time::{Duration, Instant};

        let opts = tty::Options {
            shell: Some(Shell::new("/bin/zsh".into(), vec!["-f".into(), "-i".into()])),
            ..Default::default()
        };
        let size = WindowSize { num_lines: 24, num_cols: 80, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&opts, size, 0).unwrap();
        let fd = pty.file().as_raw_fd();
        let shell = pty.child().id() as i32;
        // Al terminar (también si falla) se mata la shell: si no, soltar el PTY espera a que acabe.
        struct Kill(i32);
        impl Drop for Kill {
            fn drop(&mut self) {
                unsafe { libc::kill(self.0, libc::SIGKILL) };
            }
        }
        let _kill = Kill(shell);
        // Lo que se escribe antes de que zsh muestre el prompt se pierde: se espera a su salida.
        let mut out = [0u8; 4096];
        let until = Instant::now() + Duration::from_secs(5);
        while pty.file().read(&mut out).map_or(true, |n| n == 0) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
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
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        assert_eq!(wait(None), None);
        pty.file().write_all(b"(exec -a codex /bin/sleep 3)\n").unwrap();
        assert_eq!(wait(Some(Agent::Codex)), Some(Agent::Codex));
        unsafe { libc::kill(-foreground_pgid(fd).unwrap(), libc::SIGKILL) };
        assert_eq!(wait(None), None);
    }
}
