//! Signed-in agent accounts, shared by every window. No prompts or conversation history are needed.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Months};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use winit::event_loop::EventLoopProxy;

use crate::{agents::Agent, pane::UserEvent};

/// How often the allowance renews. Weekly limits win when a provider has both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Period {
    Week,
    Month,
}

/// What is left of the plan's allowance, in percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quota {
    pub left: u8,
    pub resets: Option<u64>,
    pub period: Period,
}

const DAY: u64 = 24 * 60 * 60;

/// Where the pace so far leads by the time the allowance renews.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pace {
    /// Too early in the period to tell.
    Early,
    /// What will have been used when it renews, in percent (less than 100).
    Lasts(u8),
    /// When it runs out, before it renews (seconds since 1970).
    RunsOut(u64),
}

impl Quota {
    /// When the current period began: a week (or a calendar month) before it renews.
    pub fn start(&self) -> Option<u64> {
        let end = self.resets?;
        match self.period {
            Period::Week => end.checked_sub(7 * DAY),
            Period::Month => {
                let end = DateTime::from_timestamp(end.try_into().ok()?, 0)?;
                end.checked_sub_months(Months::new(1))?.timestamp().try_into().ok()
            },
        }
    }

    /// Where the average pace since the period began leads, carried on from a reading taken at
    /// `at` to the renewal. `None` if it is already used up or the renewal is unknown.
    pub fn pace(&self, at: u64) -> Option<Pace> {
        let (start, end) = (self.start()?, self.resets?);
        if self.left == 0 || at <= start || at >= end {
            return None;
        }
        // In the first hours a single burst would extrapolate wildly: a week waits six hours.
        if at - start < (end - start) / 28 {
            return Some(Pace::Early);
        }
        let used = f64::from(100 - self.left);
        let by_end = used * (end - start) as f64 / (at - start) as f64;
        if by_end < 99.5 {
            return Some(Pace::Lasts(by_end.round() as u8));
        }
        Some(Pace::RunsOut(start + ((at - start) as f64 * 100.0 / used) as u64))
    }

    fn from_used(used: f64, resets: Option<u64>, period: Period) -> Option<Self> {
        (used.is_finite() && (0.0..=100.0).contains(&used))
            .then(|| Self { left: (100.0 - used).round() as u8, resets, period })
    }

    fn weekly(used: f64, resets: Option<u64>) -> Option<Self> {
        Self::from_used(used, resets, Period::Week)
    }
}

#[derive(Debug)]
pub struct Account {
    pub agent: Agent,
    pub quota: Option<Quota>,
    /// Readings of the current period, oldest first: when (seconds since 1970) and the percent
    /// used. The last one is `quota`.
    pub history: Vec<Sample>,
}

impl Account {
    fn new(agent: Agent, quota: Option<Quota>) -> Self {
        Self { agent, quota, history: Vec::new() }
    }
}

pub type Sample = (u64, u8);

#[derive(Default)]
pub struct Monitor {
    pub accounts: Vec<Account>,
    due: Option<Instant>,
    fetching: bool,
}

impl Monitor {
    /// Starts with the accounts of the last reading (`accounts.json`): asking the CLIs takes
    /// seconds, and the row waits for the slowest one. The first `tick` refreshes them.
    pub fn load() -> Self {
        let cached: Vec<Cached> = serde_json::from_value(file(cache_path())).unwrap_or_default();
        Self { accounts: from_cache(cached, &read_history(), crate::restore::now_secs()), ..Default::default() }
    }

    pub fn tick(&mut self, proxy: &EventLoopProxy<UserEvent>, now: Instant) -> Option<Instant> {
        if self.fetching {
            return None;
        }
        if self.due.is_some_and(|t| now < t) {
            return self.due;
        }
        self.fetching = true;
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            let mut accounts = read_accounts();
            record(&mut accounts, crate::restore::now_secs());
            if let Ok(json) = serde_json::to_vec(&to_cache(&accounts)) {
                write_file(&cache_path(), &json);
            }
            let _ = proxy.send_event(UserEvent::AgentAccounts(accounts));
        });
        None
    }

    pub fn loaded(&mut self, mut accounts: Vec<Account>) {
        let now = crate::restore::now_secs();
        let mut refresh = 300;
        for account in &mut accounts {
            if let Some(reset) = account.quota.and_then(|w| w.resets) {
                if reset <= now {
                    account.quota = None;
                } else {
                    // Cota mínima de 60 s para no relanzar 10+ CLIs cada segundo cerca del reset.
                    refresh = refresh.min((reset - now).max(60));
                }
            }
        }
        self.accounts = accounts;
        self.fetching = false;
        self.due = Some(Instant::now() + Duration::from_secs(refresh));
    }
}

type Output = BufReader<ChildStdout>;

// CLI status commands and JSON-RPC share a deadline. Reap the child (including wrappers) on
// success as well as timeout: app-server and Copilot normally keep waiting for more requests.
fn query<T: Send + 'static>(
    path: &Path,
    args: &[&str],
    read: impl FnOnce(ChildStdin, Output) -> Option<T> + Send + 'static,
) -> Option<T> {
    let mut child = Command::new(path)
        .args(args)
        .current_dir("/")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let input = child.stdin.take()?;
    let output = BufReader::new(child.stdout.take()?);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read(input, output));
    });
    let reply = rx.recv_timeout(Duration::from_secs(12));
    let finished = reply.is_ok();
    let result = reply.ok().flatten();
    if finished {
        // Closing stdin ends both RPC servers. Give them time to flush their state.
        for _ in 0..10 {
            if child.try_wait().ok().flatten().is_some() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    // This child owns its process group and has not been reaped, so its ID cannot be reused.
    let _ = rustix::process::kill_process_group(rustix::process::Pid::from_child(&child), rustix::process::Signal::KILL);
    let _ = child.wait();
    result
}

fn text_command(path: &Path, args: &[&str]) -> Option<String> {
    query(path, args, |input, output| {
        drop(input);
        let mut s = String::new();
        output.take(1024 * 1024).read_to_string(&mut s).ok()?;
        Some(s)
    })
}

fn rpc(input: &mut ChildStdin, output: &mut Output, request: Value) -> Option<Value> {
    writeln!(input, "{request}").ok()?;
    for line in output.lines().map_while(Result::ok) {
        let v: Value = serde_json::from_str(&line).ok()?;
        if v.get("id") == request.get("id") {
            return v.get("result").cloned();
        }
    }
    None
}

fn codex_weekly(limits: &Value) -> Option<Quota> {
    for window in [&limits["primary"], &limits["secondary"]] {
        if window["windowDurationMins"].as_u64() == Some(7 * 24 * 60) {
            return Quota::weekly(window["usedPercent"].as_f64()?, window["resetsAt"].as_u64());
        }
    }
    None
}

fn codex(path: &Path) -> Option<Account> {
    // Keep a confirmed login even if the subsequent quota request times out.
    let (signed_in, confirmed) = mpsc::channel();
    let quota = query(path, &["app-server"], move |mut input, mut output| {
        rpc(
            &mut input,
            &mut output,
            json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"midterm","version":env!("CARGO_PKG_VERSION")}}}),
        )?;
        writeln!(input, "{}", json!({"method":"initialized"})).ok()?;
        let auth = rpc(&mut input, &mut output, json!({"id":1,"method":"account/read","params":{}}))?;
        if !auth["account"].is_object() {
            return None;
        }
        signed_in.send(()).ok()?;
        let limits = rpc(&mut input, &mut output, json!({"id":2,"method":"account/rateLimits/read","params":{}}))?;
        codex_weekly(&limits["rateLimits"])
    });
    confirmed.try_recv().ok().map(|()| Account::new(Agent::Codex, quota))
}

fn instant(v: &Value) -> Option<u64> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok()?.timestamp().try_into().ok()
}

fn claude(path: &Path) -> Option<Account> {
    let status: Value = serde_json::from_str(&text_command(path, &["auth", "status", "--json"])?).ok()?;
    if status["loggedIn"] != true {
        return None;
    }
    let mut quota = None;
    if status["authMethod"] == "claude.ai" {
        quota = query(
            path,
            &[
                "--print",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--no-session-persistence",
                "--strict-mcp-config",
                "--disable-slash-commands",
            ],
            |mut input, output| {
                writeln!(input, "{}", json!({"type":"control_request","request_id":"quota","request":{"subtype":"get_usage","skip_behaviors":true,"detached":true}})).ok()?;
                drop(input);
                for line in output.lines().map_while(Result::ok) {
                    let v: Value = serde_json::from_str(&line).ok()?;
                    let reply = &v["response"];
                    if v["type"] == "control_response" && reply["request_id"] == "quota" {
                        let week = &reply["response"]["rate_limits"]["seven_day"];
                        return Quota::weekly(week["utilization"].as_f64()?, instant(&week["resets_at"]));
                    }
                }
                None
            },
        );
    }
    Some(Account::new(Agent::Claude, quota))
}

/// One request over the Content-Length framing of `copilot --headless --stdio`, skipping notifications.
fn lsp_call(input: &mut ChildStdin, output: &mut Output, id: u32, method: &str) -> Option<Value> {
    let body = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{}}).to_string();
    write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).ok()?;
    loop {
        let mut length = None;
        loop {
            let mut header = String::new();
            if output.read_line(&mut header).ok()? == 0 {
                return None;
            }
            if header.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = header.split_once(':') {
                if k.eq_ignore_ascii_case("Content-Length") {
                    length = v.trim().parse::<usize>().ok();
                }
            }
        }
        let mut data = vec![0; length.filter(|&n| n <= 1024 * 1024)?];
        output.read_exact(&mut data).ok()?;
        let v: Value = serde_json::from_slice(&data).ok()?;
        if v["id"] == id {
            return Some(v);
        }
    }
}

/// Copilot has no weekly limit: premium requests are a monthly allowance.
fn copilot_quota(reply: &Value, now: u64) -> Option<Quota> {
    let premium = &reply["quotaSnapshots"]["premium_interactions"];
    if premium["isUnlimitedEntitlement"] != false {
        return None;
    }
    // With token-based billing `resetDate` is the time of the request, not the next renewal.
    let resets = instant(&premium["resetDate"]).filter(|&t| t > now + 3600);
    Quota::from_used(100.0 - premium["remainingPercentage"].as_f64()?, resets, Period::Month)
}

fn copilot(path: &Path) -> Option<Account> {
    let (signed_in, confirmed) = mpsc::channel();
    let quota = query(path, &["--headless", "--stdio"], move |mut input, mut output| {
        let status = lsp_call(&mut input, &mut output, 1, "auth.getStatus")?;
        if status["result"]["isAuthenticated"] != true {
            return None;
        }
        signed_in.send(()).ok()?;
        let reply = lsp_call(&mut input, &mut output, 2, "account.getQuota")?;
        copilot_quota(&reply["result"], crate::restore::now_secs())
    });
    confirmed.try_recv().ok().map(|()| Account::new(Agent::Copilot, quota))
}

/// `grok usage` needs Grok's background service, so ask its ACP agent instead. Starting it opens
/// no session and launches no MCP servers.
fn grok(path: &Path) -> Option<Quota> {
    query(path, &["agent", "--no-leader", "stdio"], |mut input, mut output| {
        let hello = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}});
        rpc(&mut input, &mut output, hello)?;
        let billing = rpc(&mut input, &mut output, json!({"jsonrpc":"2.0","id":1,"method":"_x.ai/billing","params":{}}))?;
        grok_quota(&billing["config"])
    })
}

fn grok_quota(config: &Value) -> Option<Quota> {
    let current = &config["currentPeriod"];
    let kind = current["type"].as_str()?;
    let period = if kind.ends_with("WEEKLY") {
        Period::Week
    } else if kind.ends_with("MONTHLY") {
        Period::Month
    } else {
        return None;
    };
    Quota::from_used(config["creditUsagePercent"].as_f64()?, instant(&current["end"]), period)
}

/// `agy -p /usage` reads the account quota without starting a turn. Each model group has its own
/// weekly bucket; the tightest one is what is left.
fn antigravity_quota(reply: &Value) -> Option<Quota> {
    reply["command"]["data"]["groups"]
        .as_array()?
        .iter()
        .filter_map(|group| group["buckets"].as_array())
        .flatten()
        .filter(|bucket| bucket["window"] == "weekly")
        .filter_map(|b| Quota::weekly(100.0 * (1.0 - b["remaining_fraction"].as_f64()?), instant(&b["reset_time"])))
        .min_by_key(|q| q.left)
}

fn file(path: PathBuf) -> Value {
    std::fs::File::open(path).ok().and_then(|f| serde_json::from_reader(f.take(1024 * 1024)).ok()).unwrap_or_default()
}

fn populated(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.is_empty())
}
fn oauth(v: &Value) -> bool {
    populated(&v["refresh_token"]) || populated(&v["access_token"])
}

fn junie(home: &Path) -> bool {
    let dir = std::env::var_os("JUNIE_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".junie"));
    let fallback = file(dir.join("secure_credentials.json"));
    if fallback.as_object().is_some_and(|o| o.iter().any(|(k, v)| k.ends_with("jb-account-stored") && populated(v))) {
        return true;
    }
    // Query only item attributes. Trust and encryption keys live under the same service even after logout.
    let security = Path::new("/usr/bin/security");
    let Some(meta) = text_command(security, &["find-generic-password", "-s", "junie-cli"]) else { return false };
    let Some(key) = meta.lines().find_map(|l| l.trim().strip_prefix("\"acct\"<blob>=\"")?.strip_suffix('"')) else {
        return false;
    };
    let Some(prefix) = key.get(..64).filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit())) else { return false };
    let account = format!("{prefix}jb-account-stored");
    text_command(security, &["find-generic-password", "-s", "junie-cli", "-a", &account])
        .is_some_and(|s| s.contains(&account))
}

fn account(agent: Agent, path: &Path, home: &Path) -> Option<Account> {
    let mut quota = None;
    let signed_in = match agent {
        Agent::Claude => return claude(path),
        Agent::Codex => return codex(path),
        Agent::Copilot => return copilot(path),
        Agent::Cursor => {
            let status: Value = serde_json::from_str(&text_command(path, &["status", "--format", "json"])?).ok()?;
            status["isAuthenticated"] == true
        },
        Agent::Gemini => oauth(&file(home.join(".gemini/oauth_creds.json"))),
        Agent::Antigravity => {
            // Recent versions move the login from this file to the keychain on first run, so an
            // answered /usage also proves it. Print mode only tries a silent refresh, never a browser.
            let stored = oauth(&file(home.join(".gemini/antigravity-cli/antigravity-oauth-token"))["token"]);
            let reply = text_command(path, &["-p", "/usage", "--output-format", "json"])
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .filter(|r| r["status"] == "SUCCESS");
            quota = reply.as_ref().and_then(antigravity_quota);
            stored || reply.is_some()
        },
        Agent::Junie => junie(home),
        Agent::OpenCode => {
            let dir = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
            file(dir.join("opencode/auth.json")).as_object().is_some_and(|p| {
                p.values().any(|v| match v["type"].as_str() {
                    Some("oauth") => populated(&v["access"]) || populated(&v["refresh"]),
                    Some("api") => populated(&v["key"]),
                    _ => false,
                })
            })
        },
        Agent::Grok => {
            let auth =
                std::env::var_os("GROK_AUTH_PATH").map(PathBuf::from).unwrap_or_else(|| home.join(".grok/auth.json"));
            let signed_in = file(auth)
                .as_object()
                .is_some_and(|p| p.values().any(|v| populated(&v["key"]) || populated(&v["refresh_token"])));
            if signed_in {
                quota = grok(path);
            }
            signed_in
        },
        Agent::Kimi => {
            let dir = home.join(".kimi-code");
            let auth = file(dir.join("credentials/kimi-code.json"));
            if !oauth(&auth) {
                // Without the Kimi Code login, a provider with its own API key also works (no
                // allowance to show: the usage endpoint is the subscription's).
                let config = std::fs::read_to_string(dir.join("config.toml")).unwrap_or_default();
                return kimi_api_key(&config).then(|| Account::new(agent, None));
            }
            let token = auth["access_token"].as_str().unwrap_or_default().to_owned();
            if !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()) {
                let region = std::fs::read_to_string(dir.join("region")).unwrap_or_default();
                let url = if region.trim() == "mainland-cn" {
                    "https://api.kimi.ai/coding/v1/usages"
                } else {
                    "https://api.kimi.com/coding/v1/usages"
                };
                quota = query(
                    Path::new("/usr/bin/curl"),
                    &["-q", "-fsS", "--max-time", "8", "-H", "@-", url],
                    move |mut input, output| {
                        writeln!(input, "Authorization: Bearer {token}").ok()?;
                        drop(input);
                        let reply: Value = serde_json::from_reader(output.take(1024 * 1024)).ok()?;
                        let week = &reply["usages"]["limit_7d"];
                        let ratio =
                            week["used_ratio"].as_f64().or_else(|| week["used_ratio"].as_str()?.parse().ok())?;
                        Quota::weekly(ratio * 100.0, instant(&week["reset_time"]))
                    },
                );
            }
            true
        },
        _ => false,
    };
    signed_in.then(|| Account::new(agent, quota))
}

/// Whether Kimi's `config.toml` has a provider with an API key (`[providers.<id>] api_key = "…"`).
fn kimi_api_key(config: &str) -> bool {
    let Ok(config) = toml::from_str::<toml::Table>(config) else { return false };
    config.get("providers").and_then(|p| p.as_table()).is_some_and(|providers| {
        providers.values().any(|p| p.get("api_key").and_then(|k| k.as_str()).is_some_and(|k| !k.trim().is_empty()))
    })
}

fn read_accounts() -> Vec<Account> {
    let home = crate::config::home_dir();
    let dirs = crate::home::bin_dirs();
    let providers = [
        (Agent::Claude, "claude"),
        (Agent::Codex, "codex"),
        (Agent::Grok, "grok"),
        (Agent::Kimi, "kimi"),
        (Agent::Antigravity, "agy"),
        (Agent::Gemini, "gemini"),
        (Agent::Cursor, "cursor-agent"),
        (Agent::Copilot, "copilot"),
        (Agent::OpenCode, "opencode"),
        (Agent::Junie, "junie"),
    ];
    std::thread::scope(|scope| {
        let tasks: Vec<_> = providers
            .into_iter()
            .filter_map(|(agent, bin)| {
                let path = dirs.iter().map(|d| d.join(bin)).find(|p| p.is_absolute() && crate::home::is_exec(p))?;
                let home = &home;
                Some(scope.spawn(move || account(agent, &path, home)))
            })
            .collect();
        tasks.into_iter().filter_map(|t| t.join().ok().flatten()).collect()
    })
}

/// Adds a reading to a history: a flat stretch keeps only its two ends, which draw the same line.
fn push(samples: &mut Vec<Sample>, (at, used): Sample) {
    if samples.last().is_some_and(|&(t, _)| t >= at) {
        return;
    }
    if let [.., (_, a), (t, b)] = samples.as_mut_slice() {
        if *a == used && *b == used {
            *t = at;
            return;
        }
    }
    samples.push((at, used));
}

fn history_path() -> PathBuf {
    crate::config::data_dir().join("usage.json")
}

fn read_history() -> BTreeMap<String, Vec<Sample>> {
    serde_json::from_value(file(history_path())).unwrap_or_default()
}

/// Replaces `path` whole (through a temporary file), so a reader never sees half of it.
fn write_file(path: &Path, data: &[u8]) {
    let tmp = path.with_extension("json.tmp");
    let saved = (|| {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(&tmp, data).ok()?;
        std::fs::rename(&tmp, path).ok()
    })();
    if saved.is_none() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The accounts of the last reading, as `accounts.json` keeps them (see `Monitor::load`).
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Cached {
    agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resets: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    monthly: bool,
}

fn cache_path() -> PathBuf {
    crate::config::data_dir().join("accounts.json")
}

fn to_cache(accounts: &[Account]) -> Vec<Cached> {
    accounts
        .iter()
        .map(|a| Cached {
            agent: format!("{:?}", a.agent),
            left: a.quota.map(|q| q.left),
            resets: a.quota.and_then(|q| q.resets),
            monthly: a.quota.is_some_and(|q| q.period == Period::Month),
        })
        .collect()
}

/// The cached accounts with their readings from `usage.json`. An allowance that has renewed
/// since is no longer known (as in `Monitor::loaded`).
fn from_cache(cached: Vec<Cached>, history: &BTreeMap<String, Vec<Sample>>, now: u64) -> Vec<Account> {
    cached
        .into_iter()
        .filter_map(|c| {
            let agent = Agent::ALL.into_iter().find(|a| format!("{a:?}") == c.agent)?;
            let period = if c.monthly { Period::Month } else { Period::Week };
            let quota = c
                .left
                .filter(|&left| left <= 100)
                .map(|left| Quota { left, resets: c.resets, period })
                .filter(|q| q.resets.is_none_or(|r| r > now));
            let history = quota.and(history.get(&c.agent)).cloned().unwrap_or_default();
            Some(Account { agent, quota, history })
        })
        .collect()
}

/// Keeps every reading of the allowance in `usage.json`, so the chart of the period survives
/// restarts, and hands each account the readings of its current period. Several windows or
/// processes may write it: the last one wins, losing a reading at most.
fn record(accounts: &mut [Account], now: u64) {
    let mut all = read_history();
    for account in accounts.iter_mut() {
        let samples = all.entry(format!("{:?}", account.agent)).or_default();
        if let Some(quota) = account.quota.filter(|q| q.resets.is_none_or(|r| r > now)) {
            push(samples, (now, 100 - quota.left));
            let from = quota.start().unwrap_or(now.saturating_sub(31 * DAY));
            samples.retain(|&(t, _)| t >= from);
        }
        account.history.clone_from(samples);
    }
    // Agents signed out for a month leave nothing behind.
    all.retain(|_, samples| samples.last().is_some_and(|&(t, _)| t + 31 * DAY > now));
    if let Ok(json) = serde_json::to_vec(&all) {
        write_file(&history_path(), &json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_accounts_come_back_with_their_history_until_the_allowance_renews() {
        let now = 1_800_000_000;
        let accounts = vec![
            Account::new(Agent::Claude, Quota::weekly(30.0, Some(now + DAY))),
            Account::new(Agent::Copilot, Quota::from_used(60.0, Some(now + DAY), Period::Month)),
            Account::new(Agent::Grok, Quota::weekly(10.0, Some(now - 1))),
            Account::new(Agent::Cursor, None),
        ];
        let json = serde_json::to_vec(&to_cache(&accounts)).unwrap();
        let mut cached: Vec<Cached> = serde_json::from_slice(&json).unwrap();
        cached.push(Cached { agent: "Gone".into(), left: None, resets: None, monthly: false });
        let history = BTreeMap::from([("Claude".into(), vec![(now - 60, 30)]), ("Grok".into(), vec![(now - 60, 90)])]);
        let back = from_cache(cached, &history, now);
        let agents: Vec<_> = back.iter().map(|a| a.agent).collect();
        assert_eq!(agents, [Agent::Claude, Agent::Copilot, Agent::Grok, Agent::Cursor]);
        assert_eq!(back[0].quota, accounts[0].quota);
        assert_eq!(back[0].history, [(now - 60, 30)]);
        assert_eq!(back[1].quota, accounts[1].quota);
        // Renewed since the reading: signed in, allowance unknown.
        assert_eq!((back[2].quota, back[2].history.len()), (None, 0));
        assert_eq!(back[3].quota, None);
    }

    #[test]
    fn expired_week_keeps_the_account_and_discards_its_previous_allowance() {
        let mut monitor = Monitor::default();
        monitor.loaded(vec![Account::new(Agent::Claude, Quota::weekly(100.0, Some(1)))]);
        assert_eq!(monitor.accounts.len(), 1);
        assert_eq!(monitor.accounts[0].quota, None);
        monitor.loaded(Vec::new());
        assert!(monitor.accounts.is_empty());
    }

    #[test]
    fn the_pace_so_far_says_whether_it_lasts_until_the_reset() {
        let end = 1_800_000_000;
        let start = end - 7 * DAY;
        let week = |used| Quota::weekly(used, Some(end)).unwrap();
        assert_eq!(week(10.0).start(), Some(start));
        // Half the week gone and 30 % used: 60 % by the reset.
        assert_eq!(week(30.0).pace(start + 7 * DAY / 2), Some(Pace::Lasts(60)));
        // Half the week gone and 80 % used: runs out at five eighths of it.
        assert_eq!(week(80.0).pace(start + 7 * DAY / 2), Some(Pace::RunsOut(start + 7 * DAY * 5 / 8)));
        assert_eq!(week(0.0).pace(start + DAY), Some(Pace::Lasts(0)));
        assert_eq!(week(5.0).pace(start + 3600), Some(Pace::Early));
        assert_eq!(week(100.0).pace(start + DAY), None);
        assert_eq!(Quota::weekly(10.0, None).unwrap().pace(start + DAY), None);
        let month = Quota::from_used(10.0, Some(1_796_083_200), Period::Month).unwrap();
        assert_eq!(month.start(), Some(1_793_491_200)); // 2026-12-01 → 2026-11-01
    }

    #[test]
    fn a_history_keeps_the_ends_of_flat_stretches() {
        let mut h = Vec::new();
        for s in [(1, 5), (2, 5), (3, 5), (4, 6), (4, 7), (3, 8), (5, 6)] {
            push(&mut h, s);
        }
        assert_eq!(h, [(1, 5), (3, 5), (4, 6), (5, 6)]);
    }

    #[test]
    fn weekly_is_identified_by_duration_in_either_slot() {
        let week = json!({"usedPercent":73,"windowDurationMins":10080,"resetsAt":1800000000});
        let short = json!({"usedPercent":99,"windowDurationMins":300});
        for data in [json!({"primary":week}), json!({"primary":short,"secondary":week})] {
            assert_eq!(codex_weekly(&data), Some(Quota { left: 27, resets: Some(1800000000), period: Period::Week }));
        }
        assert_eq!(codex_weekly(&json!({"primary":short})), None);
        assert_eq!(Quota::weekly(-1.0, None), None);
        assert_eq!(Quota::weekly(100.0, None).unwrap().left, 0);
    }

    #[test]
    fn grok_reports_its_billing_period() {
        let config = json!({"creditUsagePercent":30.0,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY","start":"2026-11-16T10:29:56.703230+00:00","end":"2026-11-23T10:29:56.703230+00:00"}});
        assert_eq!(grok_quota(&config), Some(Quota { left: 70, resets: Some(1795429796), period: Period::Week }));
        let monthly = json!({"creditUsagePercent":5,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_MONTHLY"}});
        assert_eq!(grok_quota(&monthly).map(|q| (q.left, q.period)), Some((95, Period::Month)));
        assert_eq!(grok_quota(&json!({"creditUsagePercent":5,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_DAILY"}})), None);
    }

    #[test]
    fn antigravity_shows_its_tightest_weekly_bucket() {
        let reply = json!({"command":{"data":{"groups":[
            {"buckets":[{"window":"weekly","remaining_fraction":0.8,"reset_time":"2026-11-27T09:58:32Z"},
                        {"window":"5h","remaining_fraction":0.1,"reset_time":"2026-11-20T14:58:32Z"}]},
            {"buckets":[{"window":"weekly","remaining_fraction":0.35,"reset_time":"2026-11-27T09:58:32Z"},
                        {"window":"weekly","reset_time":"2026-11-27T09:58:32Z"}]}]}}});
        assert_eq!(antigravity_quota(&reply), Some(Quota { left: 35, resets: Some(1795773512), period: Period::Week }));
        assert_eq!(antigravity_quota(&json!({"command":{"data":{"groups":[]}}})), None);
    }

    #[test]
    fn copilot_shows_the_monthly_premium_allowance() {
        let now = 1795000000;
        let snapshot = |reset: &str| {
            json!({"quotaSnapshots":{
                "chat":{"isUnlimitedEntitlement":true,"remainingPercentage":100},
                "premium_interactions":{"isUnlimitedEntitlement":false,"remainingPercentage":99.2,"resetDate":reset}}})
        };
        let quota = copilot_quota(&snapshot("2026-12-01T00:00:00Z"), now).unwrap();
        assert_eq!((quota.left, quota.period, quota.resets), (99, Period::Month, Some(1796083200)));
        // A reset date at the time of the request is not the next renewal.
        assert_eq!(copilot_quota(&snapshot("2026-11-18T11:06:40Z"), now).unwrap().resets, None);
        let unlimited = json!({"quotaSnapshots":{"premium_interactions":{"isUnlimitedEntitlement":true,"remainingPercentage":100}}});
        assert_eq!(copilot_quota(&unlimited, now), None);
    }

    #[test]
    fn kimi_counts_a_provider_with_its_own_api_key() {
        let managed = r#"
            [providers."managed:kimi-code"]
            type = "kimi"
            api_key = ""
            [providers."managed:kimi-code".oauth]
            storage = "file"
            key = "oauth/kimi-code"
        "#;
        assert!(!kimi_api_key(managed));
        assert!(kimi_api_key(&format!("{managed}\n[providers.kimi-intl]\ntype = \"kimi\"\napi_key = \"sk-x\"\n")));
        // An API key outside a provider (web search, fetch…) is not a login.
        assert!(!kimi_api_key("[services.moonshot_search]\napi_key = \"sk-x\"\n"));
        assert!(!kimi_api_key("not toml ["));
    }
}
