//! Signed-in agent accounts, shared by every window. No prompts or conversation history are needed.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::{mpsc, Arc, Weak};
use std::time::{Duration, Instant};

use jiff::{tz::TimeZone, Timestamp, ToSpan};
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
                let end = Timestamp::from_second(end.try_into().ok()?).ok()?.to_zoned_datetime(TimeZone::UTC);
                end.checked_sub(1.month()).ok()?.timestamp().as_second().try_into().ok()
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
        (used.is_finite() && (0.0..=100.0).contains(&used)).then(|| Self {
            left: (100.0 - used).round() as u8,
            resets,
            period,
        })
    }

    fn weekly(used: f64, resets: Option<u64>) -> Option<Self> {
        Self::from_used(used, resets, Period::Week)
    }
}

/// Usage credits: what is paid beyond the plan's allowance (Claude's fast mode always draws
/// from them). Amounts are in minor units of `currency`: cents for `exponent` 2.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Credits {
    /// Spent this month.
    pub used: u64,
    /// Monthly spend limit; `None` if unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// What is left of the purchased credits, when the service says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<u64>,
    pub exponent: u8,
    pub currency: String,
    pub enabled: bool,
    /// Why they are off (`out_of_credits`…), as the service says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Why usage credits do not pay right now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CreditsState {
    On,
    /// The purchased balance is used up.
    Empty,
    /// This month's spend limit is reached.
    Capped,
    Off,
}

impl Credits {
    pub fn state(&self) -> CreditsState {
        let capped = self.limit.is_some_and(|l| self.used >= l);
        match self.reason.as_deref() {
            _ if self.enabled && !capped => CreditsState::On,
            Some("out_of_credits") => CreditsState::Empty,
            Some(r) if r.contains("limit") => CreditsState::Capped,
            _ if capped => CreditsState::Capped,
            _ => CreditsState::Off,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub agent: Agent,
    pub quota: Option<Quota>,
    /// Readings of the current period, oldest first: when (seconds since 1970) and the percent
    /// used. The last one is `quota`.
    pub history: Vec<Sample>,
    pub credits: Option<Credits>,
}

#[cfg(test)]
impl Account {
    fn new(agent: Agent, quota: Option<Quota>) -> Self {
        Self { agent, quota, history: Vec::new(), credits: None }
    }
}

pub type Sample = (u64, u8);

/// Accounts snapshot sent to the UI: intermediate updates arrive as each CLI responds (`done: false`)
/// and the final snapshot (`done: true`) finishes the refresh cycle.
#[derive(Debug)]
pub struct Update {
    session: Weak<()>,
    pub accounts: Vec<Account>,
    pub done: bool,
}

const PROVIDERS: [(Agent, &str); 10] = [
    (Agent::Claude, "claude"),
    (Agent::Codex, "codex"),
    (Agent::Grok, "grok"),
    (Agent::Kimi, "kimi"),
    (Agent::Antigravity, "agy"),
    (Agent::Gemini, "gemini"),
    (Agent::Copilot, "copilot"),
    (Agent::OpenCode, "opencode"),
    (Agent::Junie, "junie"),
    (Agent::MiniMax, "mmx"),
];

fn provider_order(agent: Agent) -> usize {
    PROVIDERS.iter().position(|&(a, _)| a == agent).unwrap_or(PROVIDERS.len())
}

/// Outcome of probing a single provider CLI or local credential store.
#[derive(Debug, PartialEq)]
enum Reading {
    /// Confirmed signed out (not authenticated or credentials missing).
    SignedOut,
    /// Confirmed signed in, with fresh quota (or confirmed none: API key, unlimited, or unsupported).
    Fresh(Option<Quota>),
    /// Like `Fresh`, with the usage credits that pay beyond the plan (Claude).
    Credited(Option<Quota>, Option<Credits>),
    /// Confirmed signed in, but the quota query failed or timed out: keep previous non-expired quota.
    QuotaUnknown,
    /// Auth check itself failed or timed out: keep previous account as-is.
    Inconclusive,
}

#[derive(Default)]
pub struct Monitor {
    // The only owner. Disabling quotas invalidates even updates already queued on the UI thread.
    session: Option<Arc<()>>,
    pub accounts: Vec<Account>,
    due: Option<Instant>,
    fetching: bool,
}

impl Monitor {
    /// Starts with the accounts of the last reading (`accounts.json`): asking the CLIs takes
    /// seconds, so the cached row is shown immediately while `tick` refreshes each agent in the
    /// background as it answers.
    pub fn load(enabled: bool) -> Self {
        if !enabled || cfg!(feature = "bench") {
            return Self::default();
        }
        let cached: Vec<Cached> = serde_json::from_value(file(cache_path())).unwrap_or_default();
        Self {
            session: Some(Arc::new(())),
            accounts: from_cache(cached, &read_history(), crate::restore::now_secs()),
            ..Default::default()
        }
    }

    pub fn tick(&mut self, proxy: &EventLoopProxy<UserEvent>, now: Instant) -> Option<Instant> {
        let session = self.session.as_ref()?;
        if self.fetching {
            return None;
        }
        if self.due.is_some_and(|t| now < t) {
            return self.due;
        }
        self.fetching = true;
        let proxy = proxy.clone();
        let previous = self.accounts.clone();
        let session = Arc::downgrade(session);
        std::thread::spawn(move || refresh_accounts(previous, &proxy, session));
        None
    }

    pub fn loaded(&mut self, update: Update) {
        if update.session.strong_count() == 0 {
            return;
        }
        let mut accounts = update.accounts;
        let now = crate::restore::now_secs();
        let mut refresh = 300;
        for account in &mut accounts {
            if let Some(reset) = account.quota.and_then(|w| w.resets) {
                if reset <= now {
                    account.quota = None;
                    account.history.clear();
                } else {
                    // Cota mínima de 60 s para no relanzar 10+ CLIs cada segundo cerca del reset.
                    refresh = refresh.min((reset - now).max(60));
                }
            }
        }
        self.accounts = accounts;
        if update.done {
            self.fetching = false;
            self.due = Some(Instant::now() + Duration::from_secs(refresh));
        }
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
    // Closing stdin ends both RPC servers. Give them time to flush their state.
    run(path, args, Duration::from_secs(12), Duration::from_millis(200), read)
}

/// Like `query`, with its own `deadline`; a child that has answered gets `grace` to exit by
/// itself, in the background, before its group is killed.
fn run<T: Send + 'static>(
    path: &Path,
    args: &[&str],
    deadline: Duration,
    grace: Duration,
    read: impl FnOnce(ChildStdin, Output) -> Option<T> + Send + 'static,
) -> Option<T> {
    // Opened from the Dock the app lacks the shell's PATH: a node script (`mmx`, `#!/usr/bin/env
    // node`) finds its node next to it, in the bin folder of its nvm or fnm install.
    let dirs = path.parent().into_iter().map(Path::to_path_buf);
    let search = std::env::join_paths(dirs.chain(std::env::var_os("PATH").iter().flat_map(std::env::split_paths)))
        .unwrap_or_default();
    let mut command = crate::os::command(path);
    command
        .args(args)
        .env("PATH", search)
        .current_dir(crate::os::neutral_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let (mut child, group) = crate::os::ChildGroup::spawn(&mut command).ok()?;
    let input = child.stdin.take()?;
    let output = BufReader::new(child.stdout.take()?);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read(input, output));
    });
    let Ok(result) = rx.recv_timeout(deadline) else {
        reap(child, group, Duration::ZERO);
        return None;
    };
    std::thread::spawn(move || reap(child, group, grace));
    result
}

/// Waits up to `grace` for the child to exit, then kills its whole group.
fn reap(mut child: Child, group: crate::os::ChildGroup, grace: Duration) {
    let until = Instant::now() + grace;
    loop {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        if Instant::now() >= until {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // This child owns its process group and has not been reaped, so its ID cannot be reused.
    group.terminate(&mut child);
}

fn text_command(path: &Path, args: &[&str]) -> Option<String> {
    query(path, args, |input, output| {
        drop(input);
        let mut s = String::new();
        output.take(1024 * 1024).read_to_string(&mut s).ok()?;
        Some(s)
    })
}

/// The first JSON value a command prints, without waiting for it to exit: `agy` prints its answer
/// and then spends seconds shutting its language server down, which it may finish in `grace`.
fn json_command(path: &Path, args: &[&str], deadline: Duration, grace: Duration) -> Option<Value> {
    run(path, args, deadline, grace, |input, output| {
        drop(input);
        serde_json::Deserializer::from_reader(output.take(1024 * 1024)).into_iter::<Value>().next()?.ok()
    })
}

fn rpc(input: &mut ChildStdin, output: &mut Output, request: Value) -> Option<Value> {
    writeln!(input, "{request}").ok()?;
    for line in output.lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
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

fn codex(path: &Path) -> Reading {
    // Keep a confirmed auth status even if the subsequent quota request times out.
    let (auth_tx, auth_rx) = mpsc::channel();
    let quota_res = query(path, &["app-server"], move |mut input, mut output| {
        rpc(
            &mut input,
            &mut output,
            json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"midterm","version":env!("CARGO_PKG_VERSION")}}}),
        )?;
        writeln!(input, "{}", json!({"method":"initialized"})).ok()?;
        let auth = rpc(&mut input, &mut output, json!({"id":1,"method":"account/read","params":{}}))?;
        if !auth["account"].is_object() {
            let _ = auth_tx.send(false);
            return None;
        }
        let _ = auth_tx.send(true);
        let limits = rpc(&mut input, &mut output, json!({"id":2,"method":"account/rateLimits/read","params":{}}))?;
        let rl = &limits["rateLimits"];
        if !rl.is_object() {
            return None;
        }
        Some(codex_weekly(rl))
    });
    match auth_rx.try_recv().ok() {
        None => Reading::Inconclusive,
        Some(false) => Reading::SignedOut,
        Some(true) => match quota_res {
            Some(q) => Reading::Fresh(q),
            None => Reading::QuotaUnknown,
        },
    }
}

fn instant(v: &Value) -> Option<u64> {
    v.as_str()?.parse::<Timestamp>().ok()?.as_second().try_into().ok()
}

fn claude(path: &Path) -> Reading {
    let Some(raw) = text_command(path, &["auth", "status", "--json"]) else {
        return Reading::Inconclusive;
    };
    let Ok(status) = serde_json::from_str::<Value>(&raw) else {
        return Reading::Inconclusive;
    };
    if status["loggedIn"] != true {
        return Reading::SignedOut;
    }
    if status["authMethod"] != "claude.ai" {
        return Reading::Fresh(None);
    }
    let quota = query(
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
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                let reply = &v["response"];
                if v["type"] == "control_response" && reply["request_id"] == "quota" {
                    let limits = &reply["response"]["rate_limits"];
                    if !limits.is_object() {
                        return None;
                    }
                    let week = &limits["seven_day"];
                    let quota =
                        week["utilization"].as_f64().and_then(|u| Quota::weekly(u, instant(&week["resets_at"])));
                    return Some((quota, claude_credits(limits)));
                }
            }
            None
        },
    );
    match quota {
        Some((q, credits)) => Reading::Credited(q, credits),
        None => Reading::QuotaUnknown,
    }
}

/// Claude's usage credits, from `rate_limits` of `get_usage`: `spend` (amounts with their
/// currency and exponent) or, in older replies, `extra_usage`. Undocumented: whatever is missing
/// is simply not shown. `None` if they were never turned on.
fn claude_credits(limits: &Value) -> Option<Credits> {
    let legacy = &limits["extra_usage"];
    let spend = &limits["spend"];
    let credits = if spend.is_object() {
        let used = &spend["used"];
        let currency = used["currency"].as_str()?.to_owned();
        let exponent = used["exponent"].as_u64().filter(|&e| e <= 6)?;
        // Another currency or exponent would not add up with `used`.
        let money = |v: &Value| {
            (v["currency"].as_str() == Some(&currency) && v["exponent"].as_u64() == Some(exponent))
                .then(|| v["amount_minor"].as_u64())
                .flatten()
        };
        Credits {
            used: money(used)?,
            limit: money(&spend["limit"]),
            balance: money(&spend["balance"]),
            exponent: exponent as u8,
            enabled: spend["enabled"].as_bool()?,
            reason: spend["disabled_reason"].as_str().map(str::to_owned),
            currency,
        }
    } else if legacy.is_object() {
        let minor = |v: &Value| v.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map(|x| x.round() as u64);
        let reason = if legacy["spend_limit_reached"] == true {
            Some("spend_limit_reached".to_owned())
        } else {
            legacy["disabled_reason"].as_str().map(str::to_owned)
        };
        Credits {
            used: minor(&legacy["used_credits"])?,
            limit: minor(&legacy["monthly_limit"]),
            balance: None,
            exponent: legacy["decimal_places"].as_u64().filter(|&e| e <= 6).unwrap_or(2) as u8,
            currency: legacy["currency"].as_str()?.to_owned(),
            enabled: legacy["is_enabled"].as_bool()?,
            reason,
        }
    } else {
        return None;
    };
    (credits.enabled || legacy["credits_ever_enabled"] != false).then_some(credits)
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

fn copilot(path: &Path) -> Reading {
    let (auth_tx, auth_rx) = mpsc::channel();
    let quota_res = query(path, &["--headless", "--stdio"], move |mut input, mut output| {
        let status = lsp_call(&mut input, &mut output, 1, "auth.getStatus")?;
        if status["result"]["isAuthenticated"] != true {
            if status["result"].is_object() {
                let _ = auth_tx.send(false);
            }
            return None;
        }
        let _ = auth_tx.send(true);
        let reply = lsp_call(&mut input, &mut output, 2, "account.getQuota")?;
        let result = &reply["result"];
        if !result["quotaSnapshots"].is_object() {
            return None;
        }
        let premium = &result["quotaSnapshots"]["premium_interactions"];
        if premium["isUnlimitedEntitlement"] == true {
            return Some(None);
        }
        copilot_quota(result, crate::restore::now_secs()).map(Some)
    });
    match auth_rx.try_recv().ok() {
        None => Reading::Inconclusive,
        Some(false) => Reading::SignedOut,
        Some(true) => match quota_res {
            Some(q) => Reading::Fresh(q),
            None => Reading::QuotaUnknown,
        },
    }
}

/// Grok Build (2.0) answers `grok usage --json` by itself in ~2 s, with no background service
/// left running (its ACP agent no longer has `_x.ai/billing`).
fn grok(path: &Path) -> Option<Option<Quota>> {
    let reply = json_command(path, &["usage", "--json"], Duration::from_secs(12), Duration::from_millis(200))?;
    (reply["status"] == "ok").then(|| grok_quota(&reply))
}

/// `{"status":"ok","plan":"Ultra","period":"weekly","usedPercent":0.94,"resetsAt":"2026-12-14T08:49:39Z",…}`.
fn grok_quota(reply: &Value) -> Option<Quota> {
    let period = match reply["period"].as_str()? {
        "weekly" => Period::Week,
        "monthly" => Period::Month,
        _ => return None,
    };
    Quota::from_used(reply["usedPercent"].as_f64()?, instant(&reply["resetsAt"]), period)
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
    // The account cache is read on the UI thread. A broken profile must not stall startup.
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let Ok(f) = options.open(path) else { return Value::Null };
    if !f.metadata().is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024) {
        return Value::Null;
    }
    serde_json::from_reader(BufReader::new(f.take(1024 * 1024))).unwrap_or_default()
}

fn populated(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.is_empty())
}
fn oauth(v: &Value) -> bool {
    populated(&v["refresh_token"]) || populated(&v["access_token"])
}

fn junie(home: &Path) -> Reading {
    let dir = std::env::var_os("JUNIE_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".junie"));
    let fallback = file(dir.join("secure_credentials.json"));
    if fallback.as_object().is_some_and(|o| o.iter().any(|(k, v)| k.ends_with("jb-account-stored") && populated(v))) {
        return Reading::Fresh(None);
    }
    // Query only item attributes. Trust and encryption keys live under the same service even after logout.
    let security = Path::new("/usr/bin/security");
    let Some(meta) = text_command(security, &["find-generic-password", "-s", "junie-cli"]) else {
        return Reading::Inconclusive;
    };
    let Some(key) = meta.lines().find_map(|l| l.trim().strip_prefix("\"acct\"<blob>=\"")?.strip_suffix('"')) else {
        return Reading::SignedOut;
    };
    let Some(prefix) = key.get(..64).filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit())) else {
        return Reading::SignedOut;
    };
    let account = format!("{prefix}jb-account-stored");
    match text_command(security, &["find-generic-password", "-s", "junie-cli", "-a", &account]) {
        Some(s) if s.contains(&account) => Reading::Fresh(None),
        Some(_) => Reading::SignedOut,
        None => Reading::Inconclusive,
    }
}

fn probe(agent: Agent, path: &Path, home: &Path) -> Reading {
    match agent {
        Agent::Claude => claude(path),
        Agent::Codex => codex(path),
        Agent::Copilot => copilot(path),
        Agent::Antigravity => antigravity(path, home),
        Agent::Gemini => {
            if oauth(&file(home.join(".gemini/oauth_creds.json"))) {
                Reading::Fresh(None)
            } else {
                Reading::SignedOut
            }
        },
        Agent::Junie => junie(home),
        Agent::MiniMax => minimax(path, home),
        Agent::OpenCode => {
            let dir = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
            let signed_in = file(dir.join("opencode/auth.json")).as_object().is_some_and(|p| {
                p.values().any(|v| match v["type"].as_str() {
                    Some("oauth") => populated(&v["access"]) || populated(&v["refresh"]),
                    Some("api") => populated(&v["key"]),
                    _ => false,
                })
            });
            if signed_in {
                Reading::Fresh(None)
            } else {
                Reading::SignedOut
            }
        },
        Agent::Grok => {
            let auth =
                std::env::var_os("GROK_AUTH_PATH").map(PathBuf::from).unwrap_or_else(|| home.join(".grok/auth.json"));
            let signed_in = file(auth)
                .as_object()
                .is_some_and(|p| p.values().any(|v| populated(&v["key"]) || populated(&v["refresh_token"])));
            if !signed_in {
                return Reading::SignedOut;
            }
            match grok(path) {
                Some(q) => Reading::Fresh(q),
                None => Reading::QuotaUnknown,
            }
        },
        Agent::Kimi => {
            let dir = home.join(".kimi-code");
            let auth = file(dir.join("credentials/kimi-code.json"));
            if !oauth(&auth) {
                // Without the Kimi Code login, a provider with its own API key also works (no
                // allowance to show: the usage endpoint is the subscription's).
                let config = std::fs::read_to_string(dir.join("config.toml")).unwrap_or_default();
                return if kimi_api_key(&config) { Reading::Fresh(None) } else { Reading::SignedOut };
            }
            let token = auth["access_token"].as_str().unwrap_or_default().to_owned();
            if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                return Reading::QuotaUnknown;
            }
            let region = std::fs::read_to_string(dir.join("region")).unwrap_or_default();
            let url = if region.trim() == "mainland-cn" {
                "https://api.kimi.ai/coding/v1/usages"
            } else {
                "https://api.kimi.com/coding/v1/usages"
            };
            #[cfg(unix)]
            let curl = PathBuf::from("/usr/bin/curl");
            #[cfg(windows)]
            let curl = platform::system32().join("curl.exe");
            let quota = query(&curl, &["-q", "-fsS", "--max-time", "8", "-H", "@-", url], move |mut input, output| {
                writeln!(input, "Authorization: Bearer {token}").ok()?;
                drop(input);
                let reply: Value = serde_json::from_reader(output.take(1024 * 1024)).ok()?;
                let week = &reply["usages"]["limit_7d"];
                let ratio = week["used_ratio"].as_f64().or_else(|| week["used_ratio"].as_str()?.parse().ok())?;
                Quota::weekly(ratio * 100.0, instant(&week["reset_time"]))
            });
            match quota {
                Some(q) => Reading::Fresh(Some(q)),
                None => Reading::QuotaUnknown,
            }
        },
        _ => Reading::SignedOut,
    }
}

/// Antigravity's account reading: if `agy` does not answer in time, the last cached reading stands.
fn antigravity(path: &Path, home: &Path) -> Reading {
    // Recent versions move the login from this file to the keychain on first run, so an answered
    // /usage also proves it. Print mode only tries a silent refresh, never a browser.
    let stored = oauth(&file(home.join(".gemini/antigravity-cli/antigravity-oauth-token"))["token"]);
    // Its silent login makes several requests before /usage runs: 3 to 13 s. The cached row
    // stays meanwhile, so it gets more time than the others.
    let args = ["-p", "/usage", "--output-format", "json"];
    let Some(reply) = json_command(path, &args, Duration::from_secs(30), Duration::from_secs(10)) else {
        return Reading::Inconclusive;
    };
    if reply["status"] == "SUCCESS" {
        Reading::Fresh(antigravity_quota(&reply))
    } else if stored {
        Reading::QuotaUnknown
    } else {
        Reading::SignedOut
    }
}

/// MiniMax CLI: signed in with `mmx auth login` (OAuth) or an API key, both in `~/.mmx/config.json`.
/// The Token Plan's weekly allowance comes from `mmx quota show`, which also renews the OAuth token.
fn minimax(path: &Path, home: &Path) -> Reading {
    let dir = std::env::var_os("MMX_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home.join(".mmx"));
    let config = file(dir.join("config.json"));
    let signed_in = oauth(&config["oauth"]);
    let key = config["api_key"].as_str().unwrap_or_default();
    if !signed_in && key.is_empty() {
        return Reading::SignedOut;
    }
    // A pay-as-you-go key (`sk-api-…`) has a balance, not an allowance; mmx prefers OAuth.
    if !signed_in && key.starts_with("sk-api-") {
        return Reading::Fresh(None);
    }
    let args = ["quota", "show", "--output", "json", "--non-interactive", "--no-color"];
    match json_command(path, &args, Duration::from_secs(12), Duration::from_millis(200))
        .as_ref()
        .and_then(minimax_quota)
    {
        Some(q) => Reading::Fresh(q),
        None => Reading::QuotaUnknown,
    }
}

/// The weekly allowance of `/v1/token_plan/remains`: one pool per `model_name` (`general` for the
/// models, `video`…; older plans had one per model). `Some(None)`: no weekly limit (status 3).
fn minimax_quota(reply: &Value) -> Option<Option<Quota>> {
    let pools = reply["model_remains"].as_array()?;
    let name = |p: &&Value| p["model_name"].as_str().unwrap_or_default().to_ascii_lowercase();
    let Some(pool) = pools
        .iter()
        .find(|p| name(p) == "general")
        .or_else(|| pools.iter().find(|p| name(p).starts_with("minimax-m")))
        .or_else(|| pools.first())
    else {
        return Some(None);
    };
    if pool["current_weekly_status"] == 3 {
        return Some(None);
    }
    // `current_weekly_remaining_percent: 56`, or as documented `current_weekly_used_percent: "19%"`.
    let used = match pool["current_weekly_remaining_percent"].as_f64() {
        Some(left) => 100.0 - left,
        None => {
            let used = &pool["current_weekly_used_percent"];
            used.as_f64().or_else(|| used.as_str()?.trim().trim_end_matches('%').trim().parse().ok())?
        },
    };
    let resets = pool["weekly_end_time"].as_u64().map(|ms| ms / 1000);
    Some(Quota::weekly(used.clamp(0.0, 100.0), resets))
}

/// Whether Kimi's `config.toml` has a provider with an API key (`[providers.<id>] api_key = "…"`).
fn kimi_api_key(config: &str) -> bool {
    let Ok(config) = toml::from_str::<toml::Table>(config) else { return false };
    config.get("providers").and_then(|p| p.as_table()).is_some_and(|providers| {
        providers.values().any(|p| p.get("api_key").and_then(|k| k.as_str()).is_some_and(|k| !k.trim().is_empty()))
    })
}

// Merely running the status command can install hundreds of MB or start a language server.
// Check for a profile first. Other providers already check local files before starting any command.
pub(crate) fn has_profile(agent: Agent, home: &Path, env: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    let setting = |name: &str| env(name).filter(|v| !v.is_empty());
    let configured =
        |key: &str, default: &str| setting(key).map(PathBuf::from).unwrap_or_else(|| home.join(default)).is_dir();
    let present = |name: &str| setting(name).is_some();
    match agent {
        Agent::Claude => {
            configured("CLAUDE_CONFIG_DIR", ".claude")
                || home.join(".claude.json").is_file()
                || ["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"].into_iter().any(present)
        },
        Agent::Codex => configured("CODEX_HOME", ".codex") || present("CODEX_API_KEY"),
        Agent::Antigravity => {
            home.join(".gemini/antigravity-cli").is_dir() || home.join(".gemini/antigravity").is_dir()
        },
        Agent::Junie => configured("JUNIE_HOME", ".junie"),
        Agent::Copilot => {
            // Copilot can also sign in through GitHub CLI.
            let gh = setting("GH_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| {
                setting("XDG_CONFIG_HOME")
                    .or_else(|| if cfg!(windows) { setting("APPDATA") } else { None })
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".config"))
                    .join("gh")
            });
            configured("COPILOT_HOME", ".copilot")
                || gh.join("hosts.yml").is_file()
                || ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"].into_iter().any(present)
        },
        // Names that other programs use too (pressly/goose is a database migration tool).
        Agent::Pi => home.join(".pi").is_dir(),
        Agent::Hermes => home.join(".hermes").is_dir(),
        Agent::OpenClaw => home.join(".openclaw").is_dir(),
        Agent::Amp => [".config/amp", ".local/share/amp", ".amp"].iter().any(|d| home.join(d).is_dir()),
        Agent::Goose => {
            [".config/goose", ".local/share/goose", "Library/Application Support/Block/goose"]
                .iter()
                .any(|d| home.join(d).is_dir())
                || setting("APPDATA").is_some_and(|d| PathBuf::from(d).join("Block/goose").is_dir())
        },
        _ => true,
    }
}

/// Queries configured providers in parallel and updates `accounts.json`, `usage.json`, and the
/// UI incrementally as each CLI finishes, preserving cached readings across transient failures.
fn refresh_accounts(mut accounts: Vec<Account>, proxy: &EventLoopProxy<UserEvent>, session: Weak<()>) {
    let send = |accounts, done| {
        let _ = proxy.send_event(UserEvent::AgentAccounts(Update { session: session.clone(), accounts, done }));
    };
    // Another instance may have changed the preference before this window regains focus.
    if !crate::config::Config::load().0.agent_quotas {
        send(Vec::new(), true);
        return;
    }
    let home = crate::config::home_dir();
    let dirs = crate::home::bin_dirs();
    let installed: Vec<(Agent, PathBuf)> = PROVIDERS
        .into_iter()
        .filter_map(|(agent, bin)| {
            let path = crate::home::find_bin(&dirs, bin)?;
            has_profile(agent, &home, |name| std::env::var_os(name)).then_some((agent, path))
        })
        .collect();
    if session.strong_count() == 0 {
        return;
    }
    let before = accounts.len();
    accounts.retain(|a| installed.iter().any(|(agent, _)| *agent == a.agent));
    if accounts.len() != before {
        save_cache(&accounts);
        send(accounts.clone(), false);
    }
    let mut history = read_history();
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| {
        for (agent, path) in installed {
            let tx = tx.clone();
            let home = &home;
            let session = &session;
            scope.spawn(move || {
                if session.strong_count() != 0 {
                    let _ = tx.send((agent, probe(agent, &path, home)));
                }
            });
        }
        drop(tx);
        for (agent, reading) in rx {
            if session.strong_count() == 0 {
                return;
            }
            let now = crate::restore::now_secs();
            let (acc_changed, hist_changed) = apply_reading(&mut accounts, &mut history, agent, reading, now);
            if hist_changed {
                save_history(&history);
            }
            if acc_changed || hist_changed {
                save_cache(&accounts);
                send(accounts.clone(), false);
            }
        }
    });
    if session.strong_count() == 0 {
        return;
    }
    // Agents signed out for a month leave nothing behind.
    let now = crate::restore::now_secs();
    let before = history.len();
    history.retain(|_, samples| samples.last().is_some_and(|&(t, _)| now.saturating_sub(t) < 31 * DAY));
    if history.len() != before {
        save_history(&history);
    }
    save_cache(&accounts);
    send(accounts, true);
}

/// Applies one provider's `reading` to `accounts` and `history`, preserving canonical provider
/// order and returning `(accounts_changed, history_changed)`.
fn apply_reading(
    accounts: &mut Vec<Account>,
    history: &mut BTreeMap<String, Vec<Sample>>,
    agent: Agent,
    reading: Reading,
    now: u64,
) -> (bool, bool) {
    let key = format!("{agent:?}");
    let prev_idx = accounts.iter().position(|a| a.agent == agent);
    let prev_account = prev_idx.map(|i| accounts[i].clone());
    let prev_valid_quota = prev_account.as_ref().and_then(|a| a.quota).filter(|q| q.resets.is_none_or(|r| r > now));
    let samples_for = |hist: &BTreeMap<String, Vec<Sample>>, quota: Option<Quota>| -> Vec<Sample> {
        quota
            .and_then(|q| {
                let from = q.start().unwrap_or(now.saturating_sub(31 * DAY));
                Some(hist.get(&key)?.iter().copied().filter(|&(t, _)| t >= from).collect())
            })
            .unwrap_or_default()
    };

    // A failed reading keeps the credits of the last one, as it keeps the quota.
    let prev_credits = prev_account.as_ref().and_then(|a| a.credits.clone());
    let (reading, credits) = match reading {
        Reading::Credited(quota, credits) => (Reading::Fresh(quota), credits),
        r => (r, None),
    };

    let mut history_changed = false;
    let next = match reading {
        Reading::SignedOut => None,
        Reading::Inconclusive => prev_account.as_ref().map(|_| Account {
            agent,
            quota: prev_valid_quota,
            history: samples_for(history, prev_valid_quota),
            credits: prev_credits,
        }),
        Reading::QuotaUnknown => Some(Account {
            agent,
            quota: prev_valid_quota,
            history: samples_for(history, prev_valid_quota),
            credits: prev_credits,
        }),
        Reading::Credited(..) => unreachable!("turned into `Fresh` above"),
        Reading::Fresh(quota) => {
            let quota = quota.filter(|q| q.resets.is_none_or(|r| r > now));
            if let Some(q) = quota {
                let samples = history.entry(key.clone()).or_default();
                let before = samples.clone();
                push(samples, (now, 100 - q.left));
                let from = q.start().unwrap_or(now.saturating_sub(31 * DAY));
                samples.retain(|&(t, _)| t >= from);
                history_changed = *samples != before;
            }
            Some(Account { agent, quota, history: samples_for(history, quota), credits })
        },
    };

    if next == prev_account {
        return (false, history_changed);
    }
    match (prev_idx, next) {
        (Some(i), Some(acc)) => accounts[i] = acc,
        (Some(i), None) => {
            accounts.remove(i);
        },
        (None, Some(acc)) => {
            accounts.push(acc);
            crate::sort::by_key(accounts, |a| provider_order(a.agent));
        },
        (None, None) => return (false, history_changed),
    }
    (true, history_changed)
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

fn save_history(history: &BTreeMap<String, Vec<Sample>>) {
    if let Ok(json) = serde_json::to_vec(history) {
        let _ = crate::os::write_private_cache(&history_path(), &json);
    }
}

fn save_cache(accounts: &[Account]) {
    if let Ok(json) = serde_json::to_vec(&to_cache(accounts)) {
        let _ = crate::os::write_private_cache(&cache_path(), &json);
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credits: Option<Credits>,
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
            credits: a.credits.clone(),
        })
        .collect()
}

/// The cached accounts with their readings from `usage.json`. An allowance that has renewed
/// since is no longer known (as in `Monitor::loaded`).
fn from_cache(cached: Vec<Cached>, history: &BTreeMap<String, Vec<Sample>>, now: u64) -> Vec<Account> {
    let mut out: Vec<Account> = cached
        .into_iter()
        .filter_map(|c| {
            let agent = Agent::ALL.into_iter().find(|a| format!("{a:?}") == c.agent)?;
            let period = if c.monthly { Period::Month } else { Period::Week };
            let quota = c
                .left
                .filter(|&left| left <= 100)
                .map(|left| Quota { left, resets: c.resets, period })
                .filter(|q| q.resets.is_none_or(|r| r > now));
            let history = quota
                .and_then(|q| {
                    let from = q.start().unwrap_or(now.saturating_sub(31 * DAY));
                    Some(history.get(&c.agent)?.iter().copied().filter(|&(t, _)| t >= from).collect())
                })
                .unwrap_or_default();
            Some(Account { agent, quota, history, credits: c.credits })
        })
        .collect();
    crate::sort::by_key(&mut out, |a| provider_order(a.agent));
    out.dedup_by_key(|a| a.agent);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_home_does_not_bootstrap_agents_to_read_quotas() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        for (agent, dir) in [
            (Agent::Copilot, ".copilot"),
            (Agent::Codex, ".codex"),
            (Agent::Claude, ".claude"),
            (Agent::Antigravity, ".gemini/antigravity-cli"),
            (Agent::Junie, ".junie"),
            // Also used by the background updates: other programs share these names.
            (Agent::Pi, ".pi"),
            (Agent::Hermes, ".hermes"),
            (Agent::OpenClaw, ".openclaw"),
            (Agent::Amp, ".config/amp"),
            (Agent::Goose, ".config/goose"),
        ] {
            assert!(!has_profile(agent, home, |_| None), "{agent:?}");
            std::fs::create_dir_all(home.join(dir)).unwrap();
            assert!(has_profile(agent, home, |_| None), "{agent:?}");
        }
    }

    #[test]
    fn custom_profiles_and_copilot_sign_in_without_a_default_profile() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let profile = home.join("custom profile");
        std::fs::create_dir(&profile).unwrap();
        for (agent, key) in [
            (Agent::Copilot, "COPILOT_HOME"),
            (Agent::Codex, "CODEX_HOME"),
            (Agent::Claude, "CLAUDE_CONFIG_DIR"),
            (Agent::Junie, "JUNIE_HOME"),
        ] {
            assert!(has_profile(agent, home, |k| (k == key).then(|| profile.clone().into_os_string())));
        }
        assert!(has_profile(Agent::Copilot, home, |k| (k == "GH_TOKEN").then(|| "example".into())));
        assert!(!has_profile(Agent::Copilot, home, |_| Some(Default::default())));
        std::fs::write(profile.join("hosts.yml"), "").unwrap();
        assert!(has_profile(Agent::Copilot, home, |k| (k == "GH_CONFIG_DIR").then(|| profile.clone().into_os_string())));
    }

    #[test]
    fn disabling_quotas_hides_accounts_and_discards_late_replies() {
        let mut monitor = Monitor { session: Some(Arc::new(())), ..Default::default() };
        let reply = Update {
            session: Arc::downgrade(monitor.session.as_ref().unwrap()),
            accounts: vec![Account::new(Agent::Copilot, None)],
            done: true,
        };
        monitor = Monitor::load(false);
        assert!(monitor.session.is_none());
        monitor.loaded(reply);
        assert!(monitor.accounts.is_empty() && monitor.due.is_none());
    }

    #[test]
    fn cached_accounts_come_back_with_their_history_until_the_allowance_renews() {
        let now = 1_800_000_000;
        let accounts = vec![
            Account::new(Agent::Gemini, None),
            Account::new(Agent::Copilot, Quota::from_used(60.0, Some(now + DAY), Period::Month)),
            Account::new(Agent::Claude, Quota::weekly(30.0, Some(now + DAY))),
            Account::new(Agent::Grok, Quota::weekly(10.0, Some(now - 1))),
        ];
        let json = serde_json::to_vec(&to_cache(&accounts)).unwrap();
        let mut cached: Vec<Cached> = serde_json::from_slice(&json).unwrap();
        cached.push(Cached { agent: "Claude".into(), left: Some(10), resets: None, monthly: false, credits: None });
        cached.push(Cached { agent: "Gone".into(), left: None, resets: None, monthly: false, credits: None });
        let history = BTreeMap::from([
            ("Claude".into(), vec![(now - 10 * DAY, 5), (now - 60, 30)]),
            ("Grok".into(), vec![(now - 60, 90)]),
        ]);
        let back = from_cache(cached, &history, now);
        // Canonical provider order, deduplicated, ignoring unknown agents.
        let agents: Vec<_> = back.iter().map(|a| a.agent).collect();
        assert_eq!(agents, [Agent::Claude, Agent::Grok, Agent::Gemini, Agent::Copilot]);
        assert_eq!(back[0].quota, accounts[2].quota);
        // Samples older than the current period are excluded.
        assert_eq!(back[0].history, [(now - 60, 30)]);
        // Renewed since the reading: signed in, allowance unknown.
        assert_eq!((back[1].quota, back[1].history.len()), (None, 0));
        assert_eq!(back[2].quota, None);
        assert_eq!(back[3].quota, accounts[1].quota);
    }

    #[test]
    fn expired_week_keeps_the_account_and_discards_its_previous_allowance() {
        let mut monitor = Monitor { session: Some(Arc::new(())), fetching: true, ..Default::default() };
        let session = Arc::downgrade(monitor.session.as_ref().unwrap());
        // Partial updates apply accounts immediately without ending the refresh cycle.
        monitor.loaded(Update {
            session: session.clone(),
            accounts: vec![Account::new(Agent::Claude, Quota::weekly(100.0, Some(1)))],
            done: false,
        });
        assert_eq!(monitor.accounts.len(), 1);
        assert_eq!(monitor.accounts[0].quota, None);
        assert!(monitor.fetching);
        assert!(monitor.due.is_none());
        // Final update clears `fetching` and schedules the next refresh.
        monitor.loaded(Update { session, accounts: Vec::new(), done: true });
        assert!(monitor.accounts.is_empty());
        assert!(!monitor.fetching);
        assert!(monitor.due.is_some());
    }

    #[test]
    fn incremental_readings_preserve_cached_accounts_and_quotas_on_transient_failures() {
        let now = 1_800_000_000;
        let claude_q = Quota::weekly(30.0, Some(now + DAY)).unwrap();
        let codex_q = Quota::weekly(60.0, Some(now + DAY)).unwrap();
        let mut history =
            BTreeMap::from([("Claude".into(), vec![(now - 120, 30)]), ("Codex".into(), vec![(now - 120, 60)])]);
        let mut accounts = vec![
            Account { agent: Agent::Claude, quota: Some(claude_q), history: vec![(now - 120, 30)], credits: None },
            Account { agent: Agent::Codex, quota: Some(codex_q), history: vec![(now - 120, 60)], credits: None },
        ];

        // Transient timeout on auth keeps cached account + quota untouched without adding history.
        assert_eq!(
            apply_reading(&mut accounts, &mut history, Agent::Claude, Reading::Inconclusive, now),
            (false, false)
        );
        assert_eq!(accounts[0].quota, Some(claude_q));
        assert_eq!(history["Claude"], [(now - 120, 30)]);

        // Transient quota failure (signed in, rateLimits timed out) keeps valid cached quota + history.
        assert_eq!(
            apply_reading(&mut accounts, &mut history, Agent::Codex, Reading::QuotaUnknown, now),
            (false, false)
        );
        assert_eq!(accounts[1].quota, Some(codex_q));
        assert_eq!(history["Codex"], [(now - 120, 60)]);

        // Fresh reading updates quota and appends a history sample.
        let fresh_codex = Quota::weekly(65.0, Some(now + DAY)).unwrap();
        assert_eq!(
            apply_reading(&mut accounts, &mut history, Agent::Codex, Reading::Fresh(Some(fresh_codex)), now),
            (true, true)
        );
        assert_eq!(accounts[1].quota, Some(fresh_codex));
        assert_eq!(accounts[1].history, [(now - 120, 60), (now, 65)]);

        // New agent arriving out of order is inserted in canonical provider order.
        assert_eq!(
            apply_reading(&mut accounts, &mut history, Agent::Copilot, Reading::Fresh(None), now),
            (true, false)
        );
        assert_eq!(apply_reading(&mut accounts, &mut history, Agent::Grok, Reading::QuotaUnknown, now), (true, false));
        let order: Vec<_> = accounts.iter().map(|a| a.agent).collect();
        assert_eq!(order, [Agent::Claude, Agent::Codex, Agent::Grok, Agent::Copilot]);

        // Confirmed sign-out removes the account; confirmed unlimited/no-quota clears quota.
        assert_eq!(apply_reading(&mut accounts, &mut history, Agent::Claude, Reading::SignedOut, now), (true, false));
        assert_eq!(apply_reading(&mut accounts, &mut history, Agent::Codex, Reading::Fresh(None), now), (true, false));
        assert_eq!(
            accounts.iter().map(|a| (a.agent, a.quota)).collect::<Vec<_>>(),
            [(Agent::Codex, None), (Agent::Grok, None), (Agent::Copilot, None),]
        );
    }

    #[test]
    fn calendar_month_ends_and_offset_timestamps_keep_the_time_of_day() {
        for (renewal, expected) in [
            ("2028-03-31T11:24:30+01:00", "2028-02-29T10:24:30Z"),
            ("2027-03-31T10:24:30.042Z", "2027-02-28T10:24:30Z"),
            ("2027-01-01T10:24:30Z", "2026-12-01T10:24:30Z"),
        ] {
            let end = instant(&json!(renewal)).unwrap();
            let month = Quota::from_used(10.0, Some(end), Period::Month).unwrap();
            assert_eq!(month.start(), Some(instant(&json!(expected)).unwrap()));
        }
        assert_eq!(instant(&json!("1969-12-31T23:59:59Z")), None);
        assert_eq!(instant(&json!("2027-02-30T12:00:00Z")), None);
        assert_eq!(instant(&json!("2027-01-01T10:24:30")), None);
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
    fn claude_usage_credits_come_from_spend_or_extra_usage() {
        let money = |n: u64| json!({"amount_minor":n,"currency":"EUR","exponent":2});
        let limits = json!({
            "extra_usage":{"is_enabled":false,"monthly_limit":4250,"used_credits":207,"currency":"EUR","decimal_places":2,"disabled_reason":"out_of_credits","credits_ever_enabled":true},
            "spend":{"used":money(207),"limit":money(4250),"enabled":false,"disabled_reason":"out_of_credits","balance":null},
        });
        let credits = claude_credits(&limits).unwrap();
        assert_eq!((credits.used, credits.limit, credits.balance), (207, Some(4250), None));
        assert_eq!((credits.currency.as_str(), credits.exponent), ("EUR", 2));
        assert_eq!(credits.state(), CreditsState::Empty);
        // A balance in another currency would not add up.
        let mut other = limits.clone();
        other["spend"]["balance"] = json!({"amount_minor":900,"currency":"USD","exponent":2});
        assert_eq!(claude_credits(&other).unwrap().balance, None);
        other["spend"]["balance"] = money(1830);
        other["spend"]["enabled"] = json!(true);
        let on = claude_credits(&other).unwrap();
        assert_eq!((on.balance, on.state()), (Some(1830), CreditsState::On));
        // Older replies: only `extra_usage`.
        let legacy =
            json!({"extra_usage":{"is_enabled":true,"monthly_limit":null,"used_credits":27140.0,"currency":"USD"}});
        let legacy = claude_credits(&legacy).unwrap();
        assert_eq!((legacy.used, legacy.limit, legacy.exponent, legacy.state()), (27140, None, 2, CreditsState::On));
        let capped = json!({"extra_usage":{"is_enabled":false,"monthly_limit":5000,"used_credits":5000,"currency":"USD","spend_limit_reached":true}});
        assert_eq!(claude_credits(&capped).unwrap().state(), CreditsState::Capped);
        // Never turned on, or not in the reply: nothing to show.
        let never = json!({"extra_usage":{"is_enabled":false,"monthly_limit":null,"used_credits":0,"currency":"USD","credits_ever_enabled":false}});
        assert_eq!(claude_credits(&never), None);
        assert_eq!(claude_credits(&json!({"seven_day":{"utilization":5}})), None);
    }

    #[test]
    fn a_failed_reading_keeps_the_last_credits() {
        let now = 1_800_000_000;
        let credits = Credits {
            used: 207,
            limit: Some(4250),
            balance: None,
            exponent: 2,
            currency: "EUR".into(),
            enabled: false,
            reason: Some("out_of_credits".into()),
        };
        let (mut accounts, mut history) = (Vec::new(), BTreeMap::new());
        let reading = Reading::Credited(Quota::weekly(50.0, Some(now + DAY)), Some(credits.clone()));
        assert_eq!(apply_reading(&mut accounts, &mut history, Agent::Claude, reading, now), (true, true));
        assert_eq!(accounts[0].credits.as_ref(), Some(&credits));
        apply_reading(&mut accounts, &mut history, Agent::Claude, Reading::QuotaUnknown, now + 60);
        apply_reading(&mut accounts, &mut history, Agent::Claude, Reading::Inconclusive, now + 120);
        assert_eq!(accounts[0].credits.as_ref(), Some(&credits));
        // And so does the cache.
        let json = serde_json::to_vec(&to_cache(&accounts)).unwrap();
        let back = from_cache(serde_json::from_slice(&json).unwrap(), &history, now);
        assert_eq!(back[0].credits.as_ref(), Some(&credits));
        // An API key login has no credits.
        apply_reading(&mut accounts, &mut history, Agent::Claude, Reading::Fresh(None), now + 180);
        assert_eq!(accounts[0].credits, None);
    }

    #[test]
    fn grok_reports_its_billing_period() {
        let weekly = json!({"status":"ok","plan":"Ultra","period":"weekly","usedPercent":30.0,"resetsAt":"2026-11-23T10:29:56Z","payAsYouGo":{"mode":"unlimited","usedCents":0},"partialFailure":null});
        assert_eq!(grok_quota(&weekly), Some(Quota { left: 70, resets: Some(1795429796), period: Period::Week }));
        let monthly = json!({"status":"ok","period":"monthly","usedPercent":5});
        assert_eq!(grok_quota(&monthly).map(|q| (q.left, q.period)), Some((95, Period::Month)));
        assert_eq!(grok_quota(&json!({"status":"ok","period":"daily","usedPercent":5})), None);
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
    fn a_json_answer_is_read_without_waiting_for_the_command_to_exit() {
        #[cfg(unix)]
        let (sh, script) = (PathBuf::from("/bin/sh"), vec!["-c", r#"printf '{"status":"SUCCESS"}\n'; sleep 10"#]);
        #[cfg(windows)]
        let (sh, script) = (
            platform::system32().join(r"WindowsPowerShell\v1.0\powershell.exe"),
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                r#"[Console]::WriteLine('{"status":"SUCCESS"}'); Start-Sleep 10"#,
            ],
        );
        let start = Instant::now();
        let reply = json_command(&sh, &script, Duration::from_secs(5), Duration::ZERO);
        assert_eq!(reply, Some(json!({"status":"SUCCESS"})));
        assert!(start.elapsed() < Duration::from_secs(5));
        // Exiting without an answer is no answer.
        #[cfg(unix)]
        let (empty, args) = (PathBuf::from("/bin/sh"), vec!["-c", "exit 0"]);
        #[cfg(windows)]
        let (empty, args) = (platform::system32().join("cmd.exe"), vec!["/d", "/c", "exit 0"]);
        assert_eq!(json_command(&empty, &args, Duration::from_secs(5), Duration::ZERO), None);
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
    fn minimax_reads_the_weekly_allowance_of_the_general_pool() {
        // As `mmx quota show --output json` prints it (MiniMax-AI/cli#312, 2026-12).
        let reply = json!({
            "model_remains": [
                {"model_name": "video", "current_weekly_status": 1, "current_weekly_remaining_percent": 10},
                {
                    "model_name": "general",
                    "start_time": 1796900000000u64, "end_time": 1796918000000u64, "remains_time": 9000000,
                    "current_interval_total_count": 0, "current_interval_usage_count": 0,
                    "current_interval_status": 1, "current_interval_remaining_percent": 99,
                    "weekly_start_time": 1796428800000u64, "weekly_end_time": 1797033600000u64,
                    "current_weekly_total_count": 0, "current_weekly_usage_count": 0,
                    "current_weekly_status": 1, "current_weekly_remaining_percent": 56
                }
            ],
            "base_resp": {"status_code": 0, "status_msg": "success"}
        });
        let week = Quota { left: 56, resets: Some(1797033600), period: Period::Week };
        assert_eq!(minimax_quota(&reply), Some(Some(week)));
        // The documented shape: what has been used, as text.
        let documented = json!({"model_remains": [{"model_name": "general", "current_weekly_used_percent": "19%"}]});
        assert_eq!(minimax_quota(&documented), Some(Some(Quota { left: 81, resets: None, period: Period::Week })));
        // No weekly limit, no pools, or an error instead of the quota.
        let unlimited = json!({"model_remains": [{"model_name": "general", "current_weekly_status": 3}]});
        assert_eq!(minimax_quota(&unlimited), Some(None));
        assert_eq!(minimax_quota(&json!({"model_remains": []})), Some(None));
        assert_eq!(minimax_quota(&json!({"error": {"code": 3, "message": "No credentials found."}})), None);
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
