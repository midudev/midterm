//! When integration is enabled, midterm registers `midterm mcp` (see `mcp`) as an MCP server
//! in every installed agent that supports adding one from its CLI (`claude mcp add`…), scoped
//! to the user rather than a project.
//!
//! This runs once per agent, on a background thread at macOS background priority. Completed
//! registrations are recorded in `mcp-agents.json` (in the data directory): agent → registered
//! path. A recorded agent is not touched again even if it no longer has the server (if you
//! removed it yourself, that is respected), unless the app path changes (you moved it). Command
//! output is written to `mcp-agents.log`. Only the installed app (a `.app` bundle) runs this:
//! `cargo run` and the benchmark do not touch agent configuration.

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

/// Server name in each agent (its tools appear as `mcp__midterm__…`).
const NAME: &str = "midterm";
/// Delay after app launch to avoid competing with startup.
const FIRST: Duration = Duration::from_secs(3);
/// Timeout for each command.
const TIMEOUT: Duration = Duration::from_secs(30);

/// How to add (and remove) a server in each agent, per its `--help`. The server name is followed
/// by `-- <path> mcp`, which all of them accept.
struct Setup {
    bin: &'static str,
    agent: Agent,
    add: &'static [&'static str],
    /// Used to remove any existing entry with the same name before adding (opencode lacks this).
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

/// Starts registration if needed. When done, notifies the App which agents were connected (so it
/// can inform you).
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

/// Whether the agent needs to be (re)registered: never done before, or done with a different path.
fn needs(done: &BTreeMap<String, String>, bin: &str, exe: &str) -> bool {
    done.get(bin).map(String::as_str) != Some(exe)
}

/// Arguments for `add` or `remove` for the midterm server.
fn args<'a>(base: &[&'a str], exe: Option<&'a str>) -> Vec<&'a str> {
    let mut v = base.to_vec();
    v.push(NAME);
    if let Some(exe) = exe {
        v.extend(["--", exe, "mcp"]);
    }
    v
}

/// Registers midterm in installed agents that need it; returns which ones were added.
fn register(exe: &Path, enabled: impl Fn() -> bool) -> Vec<Agent> {
    let Some(exe) = exe.to_str() else { return Vec::new() };
    let state = state_path();
    let mut done: BTreeMap<String, String> =
        std::fs::read_to_string(&state).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let dirs = crate::home::bin_dirs();
    // When launched from the Dock, the app lacks the shell's PATH (and some agents are node or
    // bash scripts).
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
        // When configuring for the first time, do not delete user-defined servers with the same name.
        if let Some(remove) = a.remove.filter(|_| done.contains_key(a.bin)) {
            run(&bin, &args(remove, None), &path, out);
        }
        if run(&bin, &args(a.add, Some(exe)), &path, out) {
            done.insert(a.bin.to_string(), exe.to_string());
            added.push(a.agent);
        }
    }
    if !added.is_empty() {
        if let Ok(json) = serde_json::to_vec_pretty(&done) {
            let _ = crate::os::write_private_cache(&state, &json);
        }
    }
    added
}

/// Runs a command with its output redirected to the log and waits for completion (or timeout).
/// Returns true on success.
fn run(exe: &Path, args: &[&str], path: &std::ffi::OsStr, mut out: &File) -> bool {
    let _ = writeln!(out, "$ {} {}", exe.display(), args.join(" "));
    let (Ok(stdout), Ok(stderr)) = (out.try_clone(), out.try_clone()) else { return false };
    let mut cmd = crate::os::command(exe);
    cmd.args(args)
        .current_dir(config::home_dir())
        .env("PATH", path)
        .env("NO_COLOR", "1")
        // No terminal or stdin: no command can stall waiting for prompts.
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    // macOS background priority (minimizes CPU, disk, and network usage).
    let Ok((mut child, group)) = crate::os::ChildGroup::spawn_background(&mut cmd, None) else {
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
    // The child has its own process group and has not been reaped yet, so its ID cannot have been
    // reused.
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
        // The app was moved: register again.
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

    /// Actually registers in installed agents using a throwaway HOME:
    /// `HOME=$(mktemp -d) cargo test mcpsetup::tests::real -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real() {
        let home = std::env::var("HOME").unwrap();
        assert!(home.contains("/T/") || home.starts_with("/tmp") || home.contains("/tmp/"), "HOME de usar y tirar");
        let added = register(Path::new("/Applications/Midterm.app/Contents/MacOS/midterm"), || true);
        println!("{added:?}\n{}", std::fs::read_to_string(config::data_dir().join("mcp-agents.log")).unwrap());
        assert!(
            register(Path::new("/Applications/Midterm.app/Contents/MacOS/midterm"), || true).is_empty(),
            "solo una vez"
        );
    }
}
