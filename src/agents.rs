//! Identifies which agent (Claude Code, Codex, Antigravity…) is running in a pane so its logo
//! can be shown in the tab. Inspects the PTY's foreground process group: first its leader and,
//! if it is not an agent (`npx`, a pipeline, a wrapper script…), the rest of the group in
//! creation order. Only each process's executable and arguments count, not its title.

#[cfg(unix)]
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
    /// Grok Build, which absorbed Cursor Agent: the same `agent-host` responds to `grok` and `agent`.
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
    /// Pi, by Earendil.
    Pi,
    /// Hermes Agent, by Nous Research.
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

    /// Resolves an agent from an executable or script name (`claude`, `codex-aarch64-apple-darwin`,
    /// `/opt/homebrew/bin/gemini`…).
    pub fn from_program(path: &str) -> Option<Agent> {
        let file = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
        let name = [".js", ".mjs", ".cjs", ".py", ".sh", ".exe", ".cmd", ".ps1", ".bat"]
            .iter()
            .find_map(|e| file.strip_suffix(e))
            .unwrap_or(&file);
        Some(match name {
            "claude" => Agent::Claude,
            "codex" => Agent::Codex,
            "agy" | "antigravity" => Agent::Antigravity,
            "gemini" => Agent::Gemini,
            "copilot" => Agent::Copilot,
            "opencode" => Agent::OpenCode,
            "amp" => Agent::Amp,
            // `cursor-agent` is Cursor Agent before it became Grok Build.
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
            // Pi is always launched as `pi`: a `pi.py` is something else (computing π…).
            "pi" if file == "pi" => Agent::Pi,
            "hermes" | "hermes-agent" => Agent::Hermes,
            "openclaw" => Agent::OpenClaw,
            // Binaries with platform or version in the name. Grok Build stores its own as
            // `agent-host-2.0.15-macos-aarch64` and symlinks it as `grok`, `agent`, and `gork`.
            n if n == "agent-host" || n.starts_with("agent-host-") => Agent::Grok,
            n => match n.split_once('-')?.0 {
                "codex" => Agent::Codex,
                "grok" => Agent::Grok,
                _ => return None,
            },
        })
    }

    /// Glyph cache key: a character in private use plane 16 per logo and size (icons use
    /// plane 15).
    pub fn cache_key(self, size: u32) -> char {
        char::from_u32(0x10_0000 + self as u32 * 0x800 + size.min(0x7FF)).unwrap_or('\u{10_0000}')
    }
}

/// Programs that execute the script passed to them: the script name takes precedence.
fn is_interpreter(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    matches!(name, "node" | "nodejs" | "bun" | "deno" | "ruby" | "perl" | "sh" | "bash" | "zsh" | "dash")
        || name.starts_with("python")
}

/// Resolves the agent for a process. `exec`: the path it was invoked with; `argv`: its arguments
/// (at least the first few); `real`: the executable path with symlinks resolved.
fn agent_of(exec: &str, argv: &[String], real: &str) -> Option<Agent> {
    let arg0 = argv.first().map_or("", String::as_str);
    let mut names = vec![arg0, exec, real];
    if is_interpreter(exec) || is_interpreter(arg0) {
        if let Some(script) = argv.iter().skip(1).find(|a| !a.starts_with('-')) {
            names.push(script);
        }
    }
    // Installers that store each version separately: …/claude/versions/2.1.3.
    let parts: Vec<&str> = real.split(['/', '\\']).collect();
    if let Some(i) = parts.iter().rposition(|&p| p == "versions").filter(|&i| i > 0) {
        names.push(parts[i - 1]);
    }
    let agent = names.into_iter().find_map(Agent::from_program)?;
    // `goose` is also a database migration tool (`goose up`…).
    if agent == Agent::Goose {
        let sub = argv.get(1).map(String::as_str);
        if !matches!(sub, None | Some("session" | "s" | "run" | "web" | "acp" | "recipe" | "term")) {
            return None;
        }
    }
    Some(agent)
}

/// Foreground process group of the terminal (`fd`: the PTY master side).
#[cfg(unix)]
pub fn foreground_pgid(fd: impl AsFd) -> Option<i32> {
    rustix::termios::tcgetpgrp(fd).ok().map(|p| p.as_raw_nonzero().get())
}

/// Agent running in process group `pgid`, if any.
pub fn detect(pgid: i32) -> Option<Agent> {
    let mut pids = group(pgid);
    // Leader first, then in creation order: this ignores child processes spawned by
    // the agent (MCP servers, other agents…).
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

/// Path the process was executed with and its first arguments.
fn proc_args(pid: i32) -> Option<(String, Vec<String>)> {
    let a = ffi::proc::args(pid)?;
    Some((a.exec, a.argv.into_iter().take(8).collect()))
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
        // Native Claude Code binary: the real executable is a version number.
        let real = format!("{home}/share/claude/versions/2.1.325");
        assert_eq!(agent_of(&format!("{home}/bin/claude"), &args(&["claude"]), &real), Some(Agent::Claude));
        assert_eq!(agent_of("/x/2.1.3", &args(&["2.1.3"]), "/y/claude/versions/2.1.3"), Some(Agent::Claude));
        // Codex and Grok, with platform or version in the name.
        let codex = "/n/vendor/aarch64-apple-darwin/codex/codex-aarch64-apple-darwin";
        assert_eq!(agent_of(codex, &args(&[codex]), codex), Some(Agent::Codex));
        let grok = "/Users/x/.grok/downloads/grok-1.0.77-macos-aarch64";
        assert_eq!(agent_of(&format!("{home}/bin/grok"), &args(&["grok"]), grok), Some(Agent::Grok));
        // Grok Build: `agent` (Cursor Agent's name) and `grok` are the same `agent-host`.
        let host = "/Users/x/.grok/downloads/agent-host-2.0.15-macos-aarch64";
        assert_eq!(agent_of("/Users/x/.grok/bin/agent", &args(&["agent"]), host), Some(Agent::Grok));
        assert_eq!(agent_of("/Users/x/.grok/bin/agent", &args(&["agent"]), ""), None);
        // Node scripts: the script counts, skipping interpreter flags.
        let node = "/opt/homebrew/bin/node";
        let gemini = args(&["node", "--max-old-space-size=8192", "/opt/homebrew/bin/gemini", "-y"]);
        assert_eq!(agent_of(node, &gemini, node), Some(Agent::Gemini));
        let cursor = args(&["/Users/x/.local/bin/cursor-agent", "--use-system-ca", "/v/index.js"]);
        assert_eq!(agent_of(node, &cursor, node), Some(Agent::Grok));
        let vibe = "/Users/x/.local/share/uv/tools/mistral-vibe/bin/python3";
        assert_eq!(agent_of(vibe, &args(&[vibe, "/Users/x/.local/bin/vibe"]), vibe), Some(Agent::Vibe));
        assert_eq!(agent_of("/Users/x/.local/bin/agy", &args(&["agy"]), ""), Some(Agent::Antigravity));
        // MiniMax CLI: a node script (`mmx.mjs`) behind the `mmx` symlink.
        let mmx = args(&["node", "/Users/x/.local/share/fnm/aliases/default/bin/mmx", "text", "repl"]);
        assert_eq!(agent_of(node, &mmx, node), Some(Agent::MiniMax));
        let real =
            "/Users/x/.local/share/fnm/node-versions/v26.13.0/installation/lib/node_modules/mmx-cli/dist/mmx.mjs";
        assert_eq!(agent_of(node, &args(&["node", real]), node), Some(Agent::MiniMax));
        // Pi: its sh launcher ends up in node with its version symlink; a `pi.py` is not Pi.
        let pi = args(&["node", "/Users/x/.pi/agent/install/releases/1.6.0/node_modules/.bin/pi"]);
        assert_eq!(agent_of(node, &pi, node), Some(Agent::Pi));
        assert_eq!(agent_of("/usr/bin/python3", &args(&["python3", "pi.py"]), "/usr/bin/python3"), None);
        // Hermes Agent, a Python script in its virtualenv; OpenClaw, a node script.
        let python = "/Users/x/.hermes/hermes-agent/venv/bin/python3";
        assert_eq!(agent_of(python, &args(&[python, "/Users/x/.local/bin/hermes"]), python), Some(Agent::Hermes));
        let claw = args(&["node", "/opt/homebrew/lib/node_modules/openclaw/openclaw.mjs", "tui"]);
        assert_eq!(agent_of(node, &claw, node), Some(Agent::OpenClaw));
        // An editor or `cat` with an agent name as an argument is not an agent.
        assert_eq!(agent_of("/usr/bin/vim", &args(&["vim", "claude"]), "/usr/bin/vim"), None);
        assert_eq!(agent_of("/bin/cat", &args(&["cat", "codex.js"]), "/bin/cat"), None);
        assert_eq!(agent_of(node, &args(&["node", "/x/server.mjs"]), "/Users/x/.nvm/versions/node/v22/bin/node"), None);
        // goose the agent matches; goose the migration tool does not.
        assert_eq!(agent_of("/b/goose", &args(&["goose", "session"]), ""), Some(Agent::Goose));
        assert_eq!(agent_of("/b/goose", &args(&["goose"]), ""), Some(Agent::Goose));
        assert_eq!(agent_of("/b/goose", &args(&["goose", "postgres", "dsn", "up"]), ""), None);
        assert_ne!(Agent::Claude.cache_key(28), Agent::Codex.cache_key(28));
    }

    #[test]
    fn parses_kernel_process_arguments() {
        // The test process itself (the kernel format is tested in `ffi::proc`).
        let me = std::process::id() as i32;
        let (exec, argv) = proc_args(me).unwrap();
        let real = proc_path(me).unwrap();
        assert!(!argv.is_empty() && real.ends_with(exec.rsplit(['/', '\\']).next().unwrap()), "{exec} {real}");
        #[cfg(windows)]
        let pgid = me;
        #[cfg(unix)]
        let pgid = ffi::proc::current_group();
        assert!(group(pgid).contains(&me));
    }

    /// End-to-end, like in a pane: zsh in a PTY launches an "agent" in the foreground.
    #[test]
    #[cfg(unix)]
    fn detects_the_foreground_agent_of_a_pty() {
        use alacritty_terminal::event::WindowSize;
        use alacritty_terminal::tty::{self, Shell};
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};

        // Ships with macOS; on Linux, run if installed.
        if !std::path::Path::new("/bin/zsh").exists() {
            return;
        }
        let opts = tty::Options {
            // Keeps zsh job control enabled. Its line editor (ZLE) changes the terminal
            // mode when returning to the prompt and can block PTY teardown.
            shell: Some(Shell::new("/bin/zsh".into(), vec!["-fi".into(), "+o".into(), "zle".into()])),
            ..Default::default()
        };
        let size = WindowSize { num_lines: 24, num_cols: 80, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&opts, size, 0).unwrap();
        let fd = pty.file();
        let shell = pty.child().id() as i32;
        // Kill the shell on exit (even on failure): otherwise dropping the PTY waits for it to exit.
        struct Kill(i32);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = rustix::process::Pid::from_raw(self.0)
                    .map(|p| rustix::process::kill_process(p, rustix::process::Signal::KILL));
            }
        }
        let _kill = Kill(shell);
        // Input written before zsh prints its prompt is lost: wait for its output.
        let mut out = [0u8; 4096];
        let until = Instant::now() + Duration::from_secs(5);
        while pty.file().read(&mut out).map_or(true, |n| n == 0) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        // zsh does not yield the terminal until its output is drained, just like the reader thread does.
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
