//! Keep agents up to date: every few hours, on a separate thread, runs each installed agent's
//! self-update command (`claude update`, `codex update`…), one after another at macOS background
//! priority. Each agent knows how it was installed (its installer, npm, Homebrew…), so midterm
//! does not need to figure it out.
//!
//! Command output goes to `agent-updates.log` (in the data directory), which also serves as a
//! timestamp: restarting the app or having multiple instances open will not repeat the round.
//!
//! After each command, `--version` is checked and compared against the previous round saved in
//! `agent-versions.json`: this also catches agents that self-updated on their own (Claude Code
//! does). If the version increased, its release notes are fetched from GitHub and the app shows
//! a notification (`Updated`).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use winit::event_loop::EventLoopProxy;

use crate::agents::Agent;
use crate::config::{self, Config};
use crate::pane::UserEvent;

/// How often to check for new versions.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// How often to check whether a run is due (and whether the option is still enabled).
const CHECK: Duration = Duration::from_secs(60 * 60);
/// Delay after opening the app before the first check, to avoid competing with startup.
const FIRST: Duration = Duration::from_secs(60);
/// Per-command timeout: some download more than 200 MB.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Timeout for `--version`.
const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
/// The test agent finishes in milliseconds. For real ones, avoid frequent wakeups.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 2 } else { 250 });

/// How an agent updates itself and where it publishes release notes.
struct Updater {
    /// Executable and command arguments (from its `--help`).
    bin: &'static str,
    args: &'static [&'static str],
    agent: Agent,
    /// GitHub repository with its releases and tag prefix (`rust-v0.171.0`).
    notes: Option<(&'static str, &'static str)>,
}

/// Agents without their own update command are excluded: Gemini and Qwen self-update on launch,
/// and `mmx update` (MiniMax) just tells you to use npm.
const UPDATERS: &[Updater] = &[
    Updater { bin: "claude", args: &["update"], agent: Agent::Claude, notes: Some(("anthropics/claude-code", "v")) },
    Updater { bin: "codex", args: &["update"], agent: Agent::Codex, notes: Some(("openai/codex", "rust-v")) },
    Updater { bin: "grok", args: &["update"], agent: Agent::Grok, notes: None },
    Updater { bin: "agy", args: &["update"], agent: Agent::Antigravity, notes: None },
    Updater { bin: "copilot", args: &["update"], agent: Agent::Copilot, notes: Some(("github/copilot-cli", "v")) },
    Updater { bin: "opencode", args: &["upgrade"], agent: Agent::OpenCode, notes: Some(("anomalyco/opencode", "v")) },
    Updater { bin: "junie", args: &["update"], agent: Agent::Junie, notes: None },
    Updater {
        bin: "kimi",
        args: &["update", "--yes"],
        agent: Agent::Kimi,
        notes: Some(("MoonshotAI/kimi-code", "@moonshot-ai/kimi-code@")),
    },
    Updater { bin: "amp", args: &["update"], agent: Agent::Amp, notes: None },
    Updater { bin: "goose", args: &["update"], agent: Agent::Goose, notes: Some(("aaif-goose/goose", "v")) },
    Updater { bin: "pi", args: &["update"], agent: Agent::Pi, notes: Some(("earendil-works/pi", "v")) },
    Updater { bin: "hermes", args: &["update"], agent: Agent::Hermes, notes: Some(("NousResearch/hermes-agent", "v")) },
    // Without restarting its background service (gateway): the new version takes effect on next start.
    Updater {
        bin: "openclaw",
        args: &["update", "--no-restart"],
        agent: Agent::OpenClaw,
        notes: Some(("openclaw/openclaw", "v")),
    },
];

/// An agent whose version increased since the previous round, along with its release notes.
#[derive(Clone, Debug, PartialEq)]
pub struct Updated {
    pub agent: Agent,
    pub from: String,
    pub to: String,
    /// Release highlights, one per change in plain text, from newest version to oldest.
    /// Empty if the agent does not publish them or they could not be fetched.
    pub notes: Vec<String>,
    /// The page with the full release notes.
    pub url: Option<String>,
}

fn log_path() -> PathBuf {
    config::data_dir().join("agent-updates.log")
}

fn versions_path() -> PathBuf {
    config::data_dir().join("agent-versions.json")
}

// The in-memory preference also counts if it is disabled and writing the file fails.
// Another instance may have disabled it on disk in the meantime.
static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(value: bool) {
    ENABLED.store(value, Ordering::Release);
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire) && Config::load().0.update_agents
}

/// Starts the background thread. Skipped in benchmarks so installed tools are untouched.
pub fn start(proxy: EventLoopProxy<UserEvent>, initial: bool) {
    if cfg!(feature = "bench") {
        return;
    }
    set_enabled(initial);
    let _ = std::thread::Builder::new().name("agent-updates".into()).stack_size(256 * 1024).spawn(move || {
        std::thread::sleep(FIRST);
        loop {
            let log = log_path();
            if enabled() && due(&log, SystemTime::now()) {
                let news = run_if_due(&log);
                if !news.is_empty() {
                    let _ = proxy.send_event(UserEvent::AgentsUpdated(news));
                }
            }
            std::thread::sleep(CHECK);
        }
    });
}

fn run_if_due(log: &Path) -> Vec<Updated> {
    let Some(_lock) = crate::os::profile_lock("agent-updates.lock") else { return Vec::new() };
    if !due(log, SystemTime::now()) || !enabled() {
        return Vec::new();
    }
    run(log, &versions_path(), enabled)
}

/// Has `EVERY` elapsed since the last round (the last time the log was written)?
fn due(log: &Path, now: SystemTime) -> bool {
    let last = std::fs::metadata(log).and_then(|m| m.modified()).ok();
    last.is_none_or(|t| now.duration_since(t).unwrap_or_default() >= EVERY)
}

/// One round: updates installed agents one by one. Returns those whose version increased since
/// last time, along with their release notes.
fn run(log: &Path, versions: &Path, enabled: impl Fn() -> bool) -> Vec<Updated> {
    let dirs = crate::home::bin_dirs();
    // When launched from the Dock the app lacks the shell PATH, and some commands rely on npm,
    // brew, or curl.
    let path = crate::home::agent_path(&dirs);
    let home = config::home_dir();
    let installed: Vec<(&Updater, PathBuf)> = UPDATERS
        .iter()
        // Only agents the user has used: a `goose` or `pi` on PATH could be a different program.
        .filter(|u| crate::usage::has_profile(u.agent, &home, |name| std::env::var_os(name)))
        .filter_map(|u| {
            let exe = crate::home::find_bin(&dirs, u.bin)?;
            Some((u, exe))
        })
        .collect();
    round(log, versions, &installed, &path, &enabled)
        .into_iter()
        .take_while(|_| enabled())
        .map(|(u, from, to)| {
            let (notes, url) = match u.notes {
                Some((repo, prefix)) => release_notes(repo, prefix, &from, &to),
                None => (Vec::new(), None),
            };
            Updated { agent: u.agent, from, to, notes, url }
        })
        .collect()
}

/// Updates the agents in `installed` and records their versions in `versions`. Returns those
/// whose version increased since the previous round: from which version to which.
fn round<'a>(
    log: &Path,
    versions: &Path,
    installed: &[(&'a Updater, PathBuf)],
    path: &std::ffi::OsStr,
    enabled: impl Fn() -> bool,
) -> Vec<(&'a Updater, String, String)> {
    let dir = versions.parent().unwrap_or(Path::new("/tmp"));
    let _ = crate::os::private_dir().create(dir);
    let mut opts = crate::os::private_file();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let Ok(mut out) = opts.create(true).truncate(true).open(log) else { return Vec::new() };
    let mut known = load_versions(versions);
    let mut news = Vec::new();
    for &(u, ref exe) in installed {
        if !enabled() {
            break;
        }
        // On the first run there is nothing to compare against: check before updating.
        let before = known.get(u.bin).cloned().or_else(|| version(exe, path, dir));
        if !enabled() {
            break;
        }
        let _ = writeln!(out, "$ {} {}", u.bin, u.args.join(" "));
        let start = Instant::now();
        let status = exec(exe, u.args, path, &out, TIMEOUT);
        let _ = writeln!(out, "→ {status} ({} s)", start.elapsed().as_secs());
        if !enabled() {
            break;
        }
        let Some(after) = version(exe, path, dir) else {
            let _ = writeln!(out);
            continue;
        };
        let _ = writeln!(out, "versión: {} → {after}\n", before.as_deref().unwrap_or("?"));
        if let Some(from) = before.filter(|b| newer(&after, b)) {
            news.push((u, from, after.clone()));
        }
        known.insert(u.bin.to_string(), after);
    }
    save_versions(versions, &known);
    news
}

fn load_versions(path: &Path) -> BTreeMap<String, String> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_versions(path: &Path, known: &BTreeMap<String, String>) {
    if let Ok(json) = serde_json::to_vec_pretty(known) {
        let _ = crate::os::write_private_cache(path, &json);
    }
}

/// The installed version, parsed from `--version` (redirected through a file in `dir`).
fn version(exe: &Path, path: &std::ffi::OsStr, dir: &Path) -> Option<String> {
    let mut out = tempfile::tempfile_in(dir).ok()?;
    exec(exe, &["--version"], path, &out, VERSION_TIMEOUT);
    let mut text = String::new();
    let read = out.rewind().and_then(|_| (&mut out).take(64 * 1024).read_to_string(&mut text));
    read.ok()?;
    parse_version(&text)
}

/// The first dotted number not attached to a word (`codex-cli 0.171.0`,
/// `opencode v2.3.2`, `2026.08.11-e8db854`).
fn parse_version(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let prev = |k: usize| k.checked_sub(1).map(|k| b[k]);
        let free = |k: usize| prev(k).is_none_or(|c| !c.is_ascii_alphanumeric());
        let starts = b[i].is_ascii_digit() && (free(i) || (prev(i) == Some(b'v') && free(i - 1)));
        if !starts {
            i += 1;
            continue;
        }
        let start = i;
        let mut dots = 0;
        while i < b.len() && (b[i].is_ascii_digit() || (b[i] == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))) {
            dots += usize::from(b[i] == b'.');
            i += 1;
        }
        let glued = b.get(i).is_some_and(|c| c.is_ascii_alphabetic());
        if dots > 0 && !glued {
            return Some(s[start..i].to_string());
        }
    }
    None
}

/// Numeric parts of a version string, for comparison.
fn parts(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Is `a` newer than `b`?
fn newer(a: &str, b: &str) -> bool {
    parts(a) > parts(b)
}

/// Runs a command with output redirected to `out` and waits for it to finish (or time out).
fn exec(exe: &Path, args: &[&str], path: &std::ffi::OsStr, out: &File, timeout: Duration) -> String {
    let (Ok(stdout), Ok(stderr)) = (out.try_clone(), out.try_clone()) else {
        return "no se pudo abrir el registro".into();
    };
    let mut cmd = crate::os::command(exe);
    cmd.args(args)
        .current_dir(config::home_dir())
        .env("PATH", path)
        // No terminal or stdin: no command can stop and prompt.
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    // macOS background priority (minimal CPU, disk, and network) and standard nice value in case
    // child processes do not inherit it. Not throttled in tests (already tested in `ffi::proc`).
    #[cfg(not(test))]
    let spawned = crate::os::ChildGroup::spawn_background(&mut cmd, Some(10));
    #[cfg(test)]
    let spawned = crate::os::ChildGroup::spawn(&mut cmd);
    let Ok((mut child, group)) = spawned else { return "no se pudo lanzar".into() };
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.to_string(),
            Ok(None) => std::thread::sleep(POLL),
            Err(_) => break,
        }
    }
    // The child has its own process group and has not been reaped yet, so its ID cannot have been
    // reused.
    group.terminate(&mut child);
    "cortada por tardar demasiado".into()
}

// ───────────────────────── Release notes ─────────────────────────

/// Changes in versions from `from` (exclusive) to `to` from GitHub releases for `repo`, and the
/// page where the full notes can be read. Offline: no notes and the releases list URL.
fn release_notes(repo: &str, prefix: &str, from: &str, to: &str) -> (Vec<String>, Option<String>) {
    let fallback = format!("https://github.com/{repo}/releases");
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");
    #[cfg(unix)]
    let curl = "/usr/bin/curl";
    #[cfg(windows)]
    let curl = platform::system32().join("curl.exe");
    let reply = crate::os::command(curl)
        .args(["-q", "-fsSL", "--max-time", "15", "-H", "Accept: application/vnd.github+json", &url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Some(list) =
        reply.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
    else {
        return (Vec::new(), Some(fallback));
    };
    let releases = pick_releases(&list, prefix, from, to);
    let notes = releases.iter().flat_map(|(_, body, _)| bullets(body)).collect();
    let url = match releases.as_slice() {
        [(_, _, url)] => url.clone(),
        _ => fallback,
    };
    (notes, Some(url))
}

/// Releases (version, notes, URL) between `from` (exclusive) and `to`, newest to oldest.
/// Excludes prereleases (`-alpha`, `-nightly`…) and tags for other packages in the repo.
fn pick_releases(list: &Value, prefix: &str, from: &str, to: &str) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| !r["prerelease"].as_bool().unwrap_or(false) && !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let v = r["tag_name"].as_str()?.strip_prefix(prefix)?;
            let plain = !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.');
            (plain && newer(v, from) && !newer(v, to)).then(|| {
                let body = r["body"].as_str().unwrap_or_default().to_string();
                let html = r["html_url"]
                    .as_str()
                    .filter(|u| u.starts_with("https://github.com/") && crate::urls::safe_to_open(u))
                    .unwrap_or_default()
                    .to_string();
                (v.to_string(), body, html)
            })
        })
        .collect();
    crate::sort::by_key(&mut out, |r| std::cmp::Reverse(parts(&r.0)));
    out
}

/// Changes from Markdown release notes in plain text: top-level bullet items. Stops at the PR
/// list ("Changelog") and skips internal sections ("Chores"). Falls back to paragraphs if no bullets.
fn bullets(body: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut prose = Vec::new();
    let mut skip = false;
    for line in body.lines() {
        let line = line.trim_end();
        if let Some(head) = line.trim_start().strip_prefix('#') {
            let head = plain(head.trim_start_matches('#')).to_lowercase();
            if head.contains("changelog") {
                break;
            }
            skip = ["chore", "dependenc", "internal"].iter().any(|w| head.contains(w));
            continue;
        }
        if skip {
            continue;
        }
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let item = clean_item(&plain(item));
            if !item.is_empty() {
                items.push(item);
            }
        } else if !line.trim().is_empty() && !line.starts_with(' ') && !line.starts_with('<') {
            let text = plain(line);
            let date = text.chars().all(|c| c.is_ascii_digit() || c == '-');
            if !date && !text.starts_with("Full Changelog") {
                prose.push(text);
            }
        }
    }
    if items.is_empty() {
        prose
    } else {
        items
    }
}

/// Inline Markdown to plain text: links to their text, stripping bold and backticks.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else { break };
        let Some(end) = rest[close..].find(')').map(|i| close + i) else { break };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out.replace("**", "").replace('`', "").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strips GitHub-only noise from a changelog item: trailing PR numbers ("(#62106)", "#13684")
/// and, in changeset notes, leading PR, commit hash, and "Thanks @x! -".
fn clean_item(s: &str) -> String {
    let is_ref = |w: &str| {
        let w = w.trim_matches(|c| c == ',' || c == '(' || c == ')');
        let n = w.rsplit_once('#').map_or(w.strip_prefix('#'), |(repo, n)| (!repo.contains(' ')).then_some(n));
        n.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    };
    let mut words: Vec<&str> = s.split(' ').collect();
    // Leading: "#5191 7baee3c Thanks @x! - Text".
    let hash = |w: &str| {
        (7..=40).contains(&w.len()) && w.chars().all(|c| c.is_ascii_hexdigit()) && w.chars().any(|c| c.is_ascii_digit())
    };
    while words.first().is_some_and(|w| (w.starts_with('#') && is_ref(w)) || hash(w)) {
        words.remove(0);
    }
    if words.first() == Some(&"Thanks") {
        if let Some(i) = words.iter().position(|w| w.ends_with('!')) {
            words.drain(..=i);
        }
    }
    if words.first() == Some(&"-") {
        words.remove(0);
    }
    // Trailing: "(#61352, #61888)", "(owner/repo#1)", or "#13684".
    if let Some(i) = words.iter().rposition(|w| w.starts_with('(')) {
        if words.last().is_some_and(|w| w.ends_with(')')) && words[i..].iter().all(|w| is_ref(w)) {
            words.truncate(i);
        }
    }
    while words.last().is_some_and(|w| w.starts_with('#') && is_ref(w)) {
        words.pop();
    }
    words.join(" ").trim().to_string()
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

    #[test]
    fn versions_from_each_agent() {
        let cases = [
            ("2.1.330 (Claude Code)\n", "2.1.330"),
            ("codex-cli 0.171.0\n", "0.171.0"),
            ("grok 1.0.92 (b06756fd6256) [stable]\n", "1.0.92"),
            ("1.5.14\n", "1.5.14"),
            ("2026.08.11-e8db854\n", "2026.08.11"),
            ("GitHub Copilot CLI 1.0.114.\nRun 'copilot update' to check for updates.\n", "1.0.114"),
            ("opencode v2.3.2\n", "2.3.2"),
            ("Junie 26.11.2 (4100.11) (pid=86683): log file: /x/log-2026-11-21_213237-pid-86683.log\n", "26.11.2"),
            ("kimi, version 2.7.2\n", "2.7.2"),
            ("1.6.0\n", "1.6.0"),
            ("Hermes Agent v0.23.6 (2026.12.01)\nInstall directory: /Users/x/.hermes/hermes-agent\n", "0.23.6"),
        ];
        for (text, v) in cases {
            assert_eq!(parse_version(text).as_deref(), Some(v), "{text}");
        }
        assert_eq!(parse_version("mp3.1 error 404"), None);
        assert_eq!(parse_version("x86_64 build"), None);
    }

    #[test]
    fn compares_by_number() {
        assert!(newer("2.1.331", "2.1.330"));
        assert!(newer("0.171.0", "0.99.9"));
        assert!(newer("1.0.10", "1.0.9"));
        assert!(!newer("1.0.9", "1.0.9"));
        assert!(!newer("1.0.8", "1.0.9"));
    }

    #[test]
    fn markdown_to_plain_items() {
        let body = "## New Features\n\n\
            - Added `codex exec --remote <ADDR>` to start sessions. (#61707)\n\
            - Enabled the **TUI workspace** by default. (#61352, #61888, #61889)\n\
            - Gemini 4 Neon added to the model catalog [#13684](https://github.com/aaif-goose/goose/pull/13684)\n\
            - Fixed connectors being dropped (anthropics/claude-code#101856)\n\
            - [#5191](https://x/pull/5191) [`7baee3c`](https://x/commit/7baee3c) Thanks [@someone](https://x)! - Web: keep the draft\n\
            ## Chores\n\n- Updated Rust. (#61205)\n\
            ## Changelog\n\n- #61178 Enable speed selection @someone\n";
        assert_eq!(
            bullets(body),
            [
                "Added codex exec --remote <ADDR> to start sessions.",
                "Enabled the TUI workspace by default.",
                "Gemini 4 Neon added to the model catalog",
                "Fixed connectors being dropped",
                "Web: keep the draft",
            ]
        );
        assert_eq!(bullets("2026-11-18\n\nFixes and changes\n"), ["Fixes and changes"]);
    }

    #[test]
    fn releases_between_versions() {
        let list = serde_json::json!([
            {"tag_name": "rust-v0.173.0-alpha.1", "prerelease": true, "body": "- alpha", "html_url": "a"},
            {"tag_name": "rust-v0.172.0", "prerelease": false, "body": "- two", "html_url": "u2"},
            {"tag_name": "rust-v0.171.1", "prerelease": false, "body": "- one", "html_url": "u1"},
            {"tag_name": "rust-v0.171.0", "prerelease": false, "body": "- zero", "html_url": "u0"},
            {"tag_name": "kimi-code-desktop@0.172.0", "prerelease": false, "body": "- other", "html_url": "x"},
        ]);
        let got = pick_releases(&list, "rust-v", "0.171.0", "0.172.0");
        let versions: Vec<&str> = got.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(versions, ["0.172.0", "0.171.1"]);
    }

    #[test]
    fn versions_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("midterm-versions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent-versions.json");
        assert!(load_versions(&path).is_empty());
        let mut known = BTreeMap::new();
        known.insert("claude".to_string(), "2.1.330".to_string());
        save_versions(&path, &known);
        assert_eq!(load_versions(&path), known);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A round with a fake `claude`: the first run compares against before the update, subsequent
    /// runs against the previous round (including if it self-updated in between).
    #[test]
    #[cfg(unix)]
    fn notices_new_versions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("midterm-round-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("claude");
        let script = r#"#!/bin/sh
d=${0%/*}
case "$1" in
    --version) : > "$d/checked"; read -r v < "$d/v"; echo "$v (Claude Code)";;
    update) [ -f "$d/next" ] && mv "$d/next" "$d/v"; echo done;;
esac
"#;
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let claude = UPDATERS.iter().find(|u| u.bin == "claude").unwrap();
        let installed = [(claude, exe)];
        let (log, versions) = (dir.join("log"), dir.join("versions.json"));
        let path = std::ffi::OsString::from("/usr/bin:/bin");
        let bumps = |news: Vec<(&Updater, String, String)>| -> Vec<(String, String)> {
            news.into_iter().map(|(_, a, b)| (a, b)).collect()
        };

        std::fs::write(dir.join("v"), "2.1.329\n").unwrap();
        std::fs::write(dir.join("next"), "2.1.330\n").unwrap();
        assert!(round(&log, &versions, &installed, &path, || false).is_empty());
        assert!(dir.join("next").exists(), "no se actualiza sin permiso");
        assert!(round(&log, &versions, &installed, &path, || !dir.join("checked").exists()).is_empty());
        assert!(dir.join("checked").exists());
        assert!(dir.join("next").exists(), "respeta el cambio de preferencias mientras se comprueba la versión");
        let news = round(&log, &versions, &installed, &path, || true);
        assert_eq!(bumps(news), [("2.1.329".to_string(), "2.1.330".to_string())]);
        assert!(std::fs::read_to_string(&log).unwrap().contains("versión: 2.1.329 → 2.1.330"));

        assert!(round(&log, &versions, &installed, &path, || true).is_empty(), "sin cambios no hay aviso");

        std::fs::write(dir.join("v"), "2.1.331\n").unwrap();
        let news = round(&log, &versions, &installed, &path, || true);
        assert_eq!(bumps(news), [("2.1.330".to_string(), "2.1.331".to_string())]);
        assert_eq!(load_versions(&versions)["claude"], "2.1.331");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Fetches real release notes: `cargo test updates::tests::notes -- --ignored`.
    #[test]
    #[ignore]
    fn notes() {
        let (notes, url) = release_notes("anthropics/claude-code", "v", "2.1.329", "2.1.330");
        println!("{url:?}\n{notes:#?}");
        assert!(!notes.is_empty());
    }

    /// Actually updates installed agents: `cargo test updates::tests::real -- --ignored`.
    #[test]
    #[ignore]
    fn real() {
        let dir = std::env::temp_dir();
        let news = run(&dir.join("midterm-agent-updates.log"), &dir.join("midterm-agent-versions.json"), || {
            Config::load().0.update_agents
        });
        println!("{}", std::fs::read_to_string(dir.join("midterm-agent-updates.log")).unwrap());
        println!("{news:#?}");
    }
}
