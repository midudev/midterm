//! Saved session: on exit (⌘Q, or on macOS shutdown/logout), records where each window was, its
//! tabs and panes, and what was shown in each terminal; reopening midterm restores everything as
//! it was. Closing the last window saves nothing (only its screen position): like in Terminal,
//! closing means discarding. While running, it also auto-saves periodically (`save_live`), so if
//! it terminates abruptly (a crash, or macOS killing it), almost everything comes back.
//!
//! Each terminal's contents are saved as text with colors (ANSI sequences), with lines broken only
//! where they actually had newlines: restoring at a different width reflows just like resizing.
//! Command block marks (see `scanner`) are included, so blocks return with their command, duration,
//! and exit status. Running programs do not survive exit (shells receive SIGHUP), but a Claude Code
//! or Antigravity conversation is resumed by running `claude --resume` or `agy --resume` with its
//! id at the new shell's first prompt.
//!
//! Everything is stored in `~/Library/Application Support/midterm/session/` (`session.toml` and one
//! file per terminal), readable only by the user. Only the first open midterm instance uses it: a
//! second one (`cargo run` from another) neither restores nor overwrites it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use alacritty_terminal::Term;
use serde::{Deserialize, Serialize};

use crate::agents::Agent;
use crate::blocks::row_mark;
use crate::config;
use crate::pane::{BlockInfo, Shared};

const VERSION: u32 = 1;
/// Maximum number of rows saved per terminal (the most recent ones).
const MAX_LINES: i32 = 50_000;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Session {
    pub version: u32,
    /// When it was saved, in seconds since 1970.
    pub saved: u64,
    /// The last window had its sidebar collapsed: the first window opens that way even when there
    /// is nothing to restore (or session restore is disabled: `restore_session = false`).
    #[serde(skip_serializing_if = "is_false")]
    pub sidebar_closed: bool,
    /// Position of the last window: the first window opens there even if there is nothing to restore.
    pub last: Option<Frame>,
    /// Ordered from oldest to frontmost.
    pub windows: Vec<WinState>,
}

impl Session {
    pub fn new() -> Session {
        Session { version: VERSION, saved: now_secs(), ..Default::default() }
    }
}

/// Top-left corner and content size, in screen points.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub fullscreen: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WinState {
    pub frame: Option<Frame>,
    /// Window ⌘+ / ⌘- zoom level.
    pub zoom: f32,
    /// Sidebar width set by dragging its edge, in points (0 means default).
    #[serde(skip_serializing_if = "is_zero")]
    pub sidebar: f32,
    /// Whether the sidebar was collapsed.
    #[serde(skip_serializing_if = "is_false")]
    pub sidebar_closed: bool,
    pub active: usize,
    pub tabs: Vec<TabState>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TabState {
    /// Optional user-assigned space name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Focused pane: its index among the tree leaves, in order.
    pub focused: usize,
    /// Maximized pane (⇧⌘↩), indexed the same way as `focused`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximized: Option<usize>,
    /// Floating panes, from bottom to top. Indexed as leaves after the tree leaves.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub floats: Vec<FloatState>,
    /// Pane tree in pre-order: each split is followed by its two children.
    pub nodes: Vec<NodeState>,
}

/// A floating pane (see `layout::Float`).
#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
pub struct FloatState {
    pub node: NodeState,
    /// Size and distance from its anchor corner, in points.
    pub size: [f32; 2],
    pub offset: [f32; 2],
    /// Anchor corner: right and bottom edges.
    pub right: bool,
    pub bottom: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub pill: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub pinned: bool,
}

#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
pub struct NodeState {
    /// "split", "term", "agents", "ports", "procs", or "web".
    pub kind: String,
    /// Split: side-by-side panes and the fraction allocated to the first one.
    #[serde(skip_serializing_if = "is_false")]
    pub horizontal: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub ratio: f32,
    /// Pane folded into a vertical tab.
    #[serde(skip_serializing_if = "is_false")]
    pub folded: bool,
    pub cwd: Option<String>,
    #[cfg(windows)]
    pub profile: Option<String>,
    /// File inside the session directory containing the terminal's saved screen contents.
    pub screen: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<BlockState>,
    /// Claude Code conversation running in the pane: resumed on reopen.
    pub claude: Option<String>,
    /// The same, for Codex.
    pub codex: Option<String>,
    /// Same, for Antigravity.
    pub antigravity: Option<String>,
    /// Command to resume the latest conversation of any other agent (see `NodeState::continues`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_continue: Option<String>,
    /// Browser pane: the page it was showing.
    pub url: Option<String>,
}

impl NodeState {
    /// Records the conversation running in the pane so it can be resumed: from `pids` (its
    /// foreground processes) and the agent recognized in it.
    /// `codex` is the Codex one, if it has it (see `App::codex_threads`).
    pub fn set_conversation(&mut self, agent: Option<Agent>, pids: &[i32], codex: Option<&String>) {
        self.claude = claude_session(pids);
        self.codex = codex.filter(|_| self.claude.is_none()).cloned();
        self.antigravity = (self.claude.is_none() && agent == Some(Agent::Antigravity))
            .then(|| crate::goal::antigravity_conversation(pids))
            .flatten();
        self.agent_continue = if self.claude.is_none() && self.codex.is_none() && self.antigravity.is_none() {
            agent.and_then(continue_command).map(str::to_string)
        } else {
            None
        };
    }

    /// Command to resume the conversation that was running in the pane, if any.
    pub fn resume(&self) -> Option<String> {
        [(Agent::Claude, &self.claude), (Agent::Codex, &self.codex), (Agent::Antigravity, &self.antigravity)]
            .into_iter()
            .find_map(|(agent, id)| resume_command(agent, id.as_deref()?))
            .or_else(|| self.continues().and_then(continue_command).map(str::to_string))
    }
}

/// Command to resume the latest conversation, for agents whose conversation id is not known (leading
/// space keeps it out of shell history).
fn continue_command(agent: Agent) -> Option<&'static str> {
    Some(match agent {
        Agent::Gemini => " gemini --resume",
        Agent::OpenCode => " opencode --continue",
        Agent::Copilot => " copilot --continue",
        Agent::Qwen => " qwen --continue",
        Agent::Goose => " goose session -r",
        Agent::Kimi => " kimi --continue",
        _ => return None,
    })
}

impl NodeState {
    /// Agent that would be resumed with its latest conversation, which may also be another pane's.
    pub fn continues(&self) -> Option<Agent> {
        let cmd = self.agent_continue.as_deref()?;
        // Read back from a file: only the exact commands above are run.
        let agent = Agent::from_program(cmd.split_whitespace().next()?)?;
        (continue_command(agent) == Some(cmd)).then_some(agent)
    }
}

/// Command to resume an agent's conversation `id`, if supported (leading space keeps it out of
/// shell history).
pub fn resume_command(agent: Agent, id: &str) -> Option<String> {
    let cmd = match agent {
        Agent::Claude => "claude --resume",
        Agent::Codex => "codex resume",
        Agent::Antigravity => "agy --resume",
        _ => return None,
    };
    valid_id(id).then(|| format!(" {cmd} {id}"))
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct BlockState {
    pub id: u64,
    pub command: Option<String>,
    /// See `BlockInfo::exact`. Older sessions omit this: their multi-line commands were saved on
    /// a single line.
    #[serde(skip_serializing_if = "is_false")]
    pub exact: bool,
    pub exit: Option<i32>,
    pub secs: f32,
    pub started: bool,
}

/// Data passed to a new terminal to continue where the previous one left off.
pub struct Restored {
    /// ANSI text rendered before starting the shell.
    pub screen: Vec<u8>,
    pub blocks: Vec<BlockState>,
    /// Command executed by the shell at its first prompt (via zsh integration).
    pub run: Option<String>,
    /// Block id for the "Session restored" banner appended at the end of `screen`.
    pub banner: Option<u64>,
}

/// Appends a dim notice (`text`, with timestamp) at the bottom of `screen` in its own block
/// without a command so it does not count as output of the last block. Returns the block id.
pub fn add_banner(screen: &mut Vec<u8>, blocks: &mut Vec<BlockState>, text: &str) -> u64 {
    let id = blocks.iter().map(|b| b.id).max().unwrap_or(0) + 1;
    blocks.push(BlockState { id, ..Default::default() });
    let mark = crate::scanner::MARK_SCHEME;
    screen.extend_from_slice(
        format!("\x1b]8;id=mt{id};{mark}{id}\x1b\\\x1b[2m{text}\x1b[0m\x1b]8;;\x1b\\\r\n").as_bytes(),
    );
    id
}

fn dir() -> PathBuf {
    config::data_dir().join("session")
}

/// Whether this midterm instance owns session save/restore. Only the first opened instance does:
/// it holds a file lock (`flock`) released by the OS on process exit. Rust opens files with
/// `O_CLOEXEC`, so child shells do not inherit it.
pub fn owned() -> bool {
    static LOCK: OnceLock<Option<std::fs::File>> = OnceLock::new();
    LOCK.get_or_init(|| crate::os::profile_lock("session.lock")).is_some()
}

/// Consecutive launches that may crash while restoring the session before setting it aside. A
/// single one could just be a power loss.
const MAX_ATTEMPTS: u32 = 2;

/// Counter file tracking launches that started restoring the session without reaching `survived`.
fn attempts(base: &Path) -> PathBuf {
    base.join("session.attempts")
}

/// Called before `load`. If recent launches crashed right after restoring the session, the session
/// itself is likely the cause: move it aside without deleting it so this launch does not crash too.
/// Returns the new path.
pub fn begin() -> std::io::Result<Option<PathBuf>> {
    begin_in(&config::data_dir())
}

fn begin_in(base: &Path) -> std::io::Result<Option<PathBuf>> {
    recover_previous(base)?;
    let cur = base.join("session");
    if !cur.try_exists()? {
        return Ok(None);
    }
    let count = attempts(base);
    let failed: u32 = std::fs::read_to_string(&count).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    if failed < MAX_ATTEMPTS {
        // If recording the attempt fails, proceed with restore anyway.
        let _ = crate::os::write_private_cache(&count, (failed + 1).to_string().as_bytes());
        return Ok(None);
    }
    let aside = base.join(format!("session.failed-{}", local_time(now_secs(), "%Y%m%d-%H%M%S")));
    std::fs::rename(cur, &aside)?;
    let _ = std::fs::remove_file(count);
    Ok(Some(aside))
}

/// Startup succeeded (or exited cleanly): the session is not crashing the app.
pub fn survived() {
    let _ = std::fs::remove_file(attempts(&config::data_dir()));
}

/// Only `Ok(None)` means it is safe to start a fresh session without overwriting an existing one.
pub fn load() -> std::io::Result<Option<Session>> {
    load_from(&config::data_dir())
}

fn load_from(base: &Path) -> std::io::Result<Option<Session>> {
    use std::io::{Error, ErrorKind};
    recover_previous(base)?;
    let cur = base.join("session");
    let file = cur.join("session.toml");
    let meta = match cur.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !meta.is_dir() {
        return Err(ErrorKind::InvalidData.into());
    }
    if !file.try_exists()? && std::fs::read_dir(&cur)?.next().is_none() {
        return Ok(None);
    }
    if !file.symlink_metadata()?.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    let text = std::fs::read_to_string(file)?;
    // TOML errors include the offending line content. Do not expose it in alerts or logs.
    let s: Session = toml::from_str(&text).map_err(|_| Error::from(ErrorKind::InvalidData))?;
    if s.version != VERSION {
        return Err(ErrorKind::Unsupported.into());
    }
    if s.windows.iter().any(|w| !w.zoom.is_finite() || w.tabs.iter().any(|t| !valid_layout(t))) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Some(s))
}

/// The tree is stored flat. Validating both branches before building it recursively
/// avoids overflowing the stack on a chain of splits in a corrupted file.
fn valid_layout(tab: &TabState) -> bool {
    let mut pending = vec![0];
    for node in &tab.nodes {
        let Some(depth) = pending.pop() else { return false };
        if node.kind == "split" {
            if depth >= 128 {
                return false;
            }
            pending.extend([depth + 1; 2]);
        }
    }
    pending.is_empty() && tab.floats.iter().all(|f| f.node.kind != "split")
}

/// Saved screen contents of a terminal (`NodeState::screen`).
pub fn read_screen(name: &str) -> Vec<u8> {
    if !name.ends_with(".ans") || name.contains(['/', '\\', ':']) || name.starts_with('.') {
        return Vec::new();
    }
    let path = dir().join(name);
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    std::fs::read(path).unwrap_or_default()
}

/// If a directory swap was interrupted between the two renames, the last complete
/// session lives in `session.old`. Never overwrite it on the next startup.
fn recover_previous(base: &Path) -> std::io::Result<()> {
    let (cur, old) = (base.join("session"), base.join("session.old"));
    if !cur.try_exists()? && old.try_exists()? {
        std::fs::rename(old, cur)?;
    }
    Ok(())
}

fn replace_session(base: &Path) -> std::io::Result<()> {
    recover_previous(base)?;
    let (cur, tmp, old) = (base.join("session"), base.join("session.new"), base.join("session.old"));
    if cur.try_exists()? {
        if old.try_exists()? {
            std::fs::remove_dir_all(&old)?;
        }
        std::fs::rename(&cur, &old)?;
    }
    if let Err(e) = std::fs::rename(tmp, cur) {
        recover_previous(base)?;
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(old);
    Ok(())
}

/// Saves the session and each terminal's screen contents (filename and bytes). Written to a
/// staging directory and swapped atomically with the previous one so a partial failure leaves the
/// previous session intact.
pub fn save(session: &Session, screens: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    let base = config::data_dir();
    let tmp = base.join("session.new");
    if tmp.try_exists()? {
        std::fs::remove_dir_all(&tmp)?;
    }
    crate::os::private_dir().create(&tmp)?;
    let write = |name: &str, bytes: &[u8]| -> std::io::Result<()> {
        let mut f = crate::os::private_file().create_new(true).open(tmp.join(name))?;
        f.write_all(bytes)
    };
    for (name, bytes) in screens {
        write(name, bytes)?;
    }
    let text = toml::to_string(session).map_err(std::io::Error::other)?;
    write("session.toml", text.as_bytes())?;
    replace_session(&base)
}

/// Saves the session in place while midterm is running: writes only changed terminals (`fresh`,
/// using unused filenames), atomically replaces `session.toml`, and then removes unreferenced
/// files. If interrupted mid-way (the crash case this covers), the remaining `session.toml` is
/// intact and all files it references are in place.
pub fn save_live(session: &Session, fresh: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    recover_previous(&config::data_dir())?;
    write_live(&dir(), session, fresh)
}

fn write_live(cur: &std::path::Path, session: &Session, fresh: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    crate::os::private_dir().create(cur)?;
    let write = |name: &str, bytes: &[u8]| -> std::io::Result<()> {
        let mut f = crate::os::private_file().create_new(true).open(cur.join(name))?;
        f.write_all(bytes)
    };
    for (name, bytes) in fresh {
        write(name, bytes)?;
    }
    let text = toml::to_string(session).map_err(std::io::Error::other)?;
    let _ = std::fs::remove_file(cur.join("session.toml.new"));
    write("session.toml.new", text.as_bytes())?;
    std::fs::rename(cur.join("session.toml.new"), cur.join("session.toml"))?;
    let used: std::collections::HashSet<&str> = session
        .windows
        .iter()
        .flat_map(|w| &w.tabs)
        .flat_map(|t| t.nodes.iter().chain(t.floats.iter().map(|f| &f.node)))
        .filter_map(|n| n.screen.as_deref())
        .collect();
    for e in std::fs::read_dir(cur)?.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".ans") && !used.contains(&*name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    Ok(())
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Shared timestamp conversion for sessions, quotas, and stats, using the current local time zone.
pub fn local_date(secs: u64) -> Option<jiff::ZonedDateTime> {
    let t = jiff::Timestamp::from_second(secs.try_into().ok()?).ok()?;
    Some(t.to_zoned_datetime(jiff::tz::TimeZone::system()))
}

/// Formats `secs` (seconds since 1970) in local time using a `strftime` format string.
pub fn local_time(secs: u64, format: &str) -> String {
    let Some(t) = local_date(secs) else { return String::new() };
    jiff::fmt::strtime::format(format, &t).unwrap_or_default()
}

// ───────────────────────── Terminal ─────────────────────────

/// Captures the terminal screen and its blocks for saving. `resume`: the running program is a
/// conversation that will be resumed and tracked anew, so its block is omitted, as is an idle
/// prompt (the new shell draws its own).
///
/// If a full-screen app (vim, htop, ...) is active, saves the main screen underneath by switching
/// back to it; thus only safe on exit (when the pane is no longer rendered).
pub fn capture(s: &mut Shared, resume: bool) -> (Vec<u8>, Vec<BlockState>) {
    if s.term.mode().contains(TermMode::ALT_SCREEN) {
        s.term.swap_alt();
    }
    snapshot(s, resume).unwrap_or_default()
}

/// Like `capture`, but without mutating the terminal, for live auto-saving. Returns `None` if a
/// full-screen app is active since the main screen underneath cannot be read without exiting it.
pub fn snapshot(s: &Shared, resume: bool) -> Option<(Vec<u8>, Vec<BlockState>)> {
    if s.term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let cursor = s.term.grid().cursor.point.line.0;
    let skip = match s.blocks.back() {
        Some(b) if s.integration && (s.at_prompt || (resume && b.running())) => Some(b.id),
        _ => None,
    };
    let mut end = match skip {
        // Unmarked because the screen was cleared on start (launched from home screen): all output belongs to it.
        Some(id) => block_top(&s.term, id, cursor)
            .or_else(|| s.block(id).filter(|b| b.bare).map(|_| s.term.topmost_line().0))
            .unwrap_or(cursor),
        // With shell integration, the cursor row is output (the prompt already has its own mark).
        None if s.integration => cursor + 1,
        // Without it, the cursor row is the prompt.
        None => cursor,
    };
    // If nothing has happened since restore, drop the previous banner: the next restore will emit
    // one with the new timestamp, preventing banners from piling up in unused panes.
    let newest = s.blocks.iter().rev().find(|b| Some(b.id) != skip).map(|b| b.id);
    let banner = s.restored_banner.filter(|b| newest == Some(*b));
    if let Some(top) = banner.and_then(|b| block_top(&s.term, b, end - 1)) {
        end = top;
    }
    let screen = dump(&s.term, end);
    let blocks = s.blocks.iter().filter(|b| Some(b.id) != skip && Some(b.id) != banner).map(block_state).collect();
    Some((screen, blocks))
}

/// Serialized form of a block. Commands with a leading space stay out of shell history, so they
/// are not saved to a midterm file either.
fn block_state(b: &BlockInfo) -> BlockState {
    let command = b.command.clone().filter(|_| !b.private);
    BlockState {
        id: b.id,
        exact: b.exact && command.is_some(),
        command,
        exit: b.exit,
        secs: b.duration().or_else(|| b.started.map(|s| s.elapsed())).map_or(0.0, |d| d.as_secs_f32()),
        started: b.started.is_some(),
    }
}

/// First row of block `id` (topmost row carrying its mark), scanning upward from `from` until
/// another block's mark is hit. Returns `None` if no row has it.
fn block_top<T>(term: &Term<T>, id: u64, from: i32) -> Option<i32> {
    let top = term.topmost_line().0;
    let mut first = None;
    let mut l = from.min(term.screen_lines() as i32 - 1);
    while l >= top {
        match row_mark(term, Line(l)) {
            Some(m) if m == id => first = Some(l),
            Some(_) => break,
            None => {},
        }
        l -= 1;
    }
    first
}

/// Reconstructs a finished block: preserves its duration without a wall-clock timestamp (unlike
/// zsh history, which has one; hence omitted from the ↑ menu).
pub fn block_info(b: &BlockState, now: Instant) -> BlockInfo {
    // The file may contain any float, including infinity.
    let ran = Duration::try_from_secs_f32(b.secs).unwrap_or_default();
    let started = b.started.then(|| now.checked_sub(ran).unwrap_or(now));
    BlockInfo {
        id: b.id,
        command: b.command.clone(),
        exact: b.exact,
        started,
        finished: started.map(|_| now),
        exit: b.exit,
        private: false,
        restored: true,
        bare: false,
    }
}

/// Cell attributes serialized via SGR.
#[derive(Clone, Copy, PartialEq)]
struct Pen {
    fg: Color,
    bg: Color,
    underline: Option<Color>,
    flags: Flags,
}

const PEN_FLAGS: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

impl Pen {
    const PLAIN: Pen = Pen {
        fg: Color::Named(NamedColor::Foreground),
        bg: Color::Named(NamedColor::Background),
        underline: None,
        flags: Flags::empty(),
    };

    fn of(cell: &Cell) -> Pen {
        Pen { fg: cell.fg, bg: cell.bg, underline: cell.underline_color(), flags: cell.flags & PEN_FLAGS }
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"\x1b[0");
        let f = self.flags;
        for (flag, code) in [
            (Flags::BOLD, ";1"),
            (Flags::DIM, ";2"),
            (Flags::ITALIC, ";3"),
            (Flags::UNDERLINE, ";4"),
            (Flags::DOUBLE_UNDERLINE, ";4:2"),
            (Flags::UNDERCURL, ";4:3"),
            (Flags::DOTTED_UNDERLINE, ";4:4"),
            (Flags::DASHED_UNDERLINE, ";4:5"),
            (Flags::INVERSE, ";7"),
            (Flags::HIDDEN, ";8"),
            (Flags::STRIKEOUT, ";9"),
        ] {
            if f.contains(flag) {
                out.extend_from_slice(code.as_bytes());
            }
        }
        sgr_color(out, 38, self.fg);
        sgr_color(out, 48, self.bg);
        if let Some(c) = self.underline {
            sgr_color(out, 58, c);
        }
        out.push(b'm');
    }
}

/// `base`: 38 (foreground), 48 (background), or 58 (underline). Default colors are omitted.
fn sgr_color(out: &mut Vec<u8>, base: u8, c: Color) {
    use std::io::Write;
    match c {
        Color::Spec(rgb) => {
            let _ = write!(out, ";{base};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        },
        Color::Indexed(i) => {
            let _ = write!(out, ";{base};5;{i}");
        },
        Color::Named(n) => {
            let n = n as usize;
            let dim = NamedColor::DimBlack as usize;
            let i = match n {
                0..=15 => n,
                _ if (dim..dim + 8).contains(&n) => n - dim,
                _ => return,
            };
            let _ = match base {
                38 if i < 8 => write!(out, ";{}", 30 + i),
                38 => write!(out, ";{}", 90 + i - 8),
                48 if i < 8 => write!(out, ";{}", 40 + i),
                48 => write!(out, ";{}", 100 + i - 8),
                _ => write!(out, ";{base};5;{i}"),
            };
        },
    }
}

/// Whether the cell has visible content. A space with a background, underline, or block mark
/// (the custom prompt marks blank rows) also counts.
fn visible(cell: &Cell) -> bool {
    cell.c != ' '
        || cell.bg != Color::Named(NamedColor::Background)
        || cell.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        || cell.extra.is_some()
}

/// Maximum bytes spent on hyperlinks in a dump. The URI is emitted each time the active link
/// changes: a few bytes per cell could repeat it until memory runs out. Remaining links fall back
/// to plain text.
const LINKS_MAX: usize = 4 * 1024 * 1024;

fn write_link(out: &mut Vec<u8>, link: Option<&Hyperlink>) {
    use std::io::Write;
    match link {
        Some(l) => {
            let _ = write!(out, "\x1b]8;id={};{}\x1b\\", l.id(), l.uri());
        },
        None => out.extend_from_slice(b"\x1b]8;;\x1b\\"),
    }
}

/// Dumps terminal scrollback and screen up to (excluding) row `end` as text with ANSI attributes.
/// Soft-wrapped rows are emitted contiguously (reflowing automatically when replayed at another
/// width); hard line breaks end with `\r\n`. Leading and trailing blank rows are trimmed, and the
/// output leaves the cursor at the start of a new line.
pub fn dump<T: EventListener>(term: &Term<T>, end: i32) -> Vec<u8> {
    let grid = term.grid();
    let cols = grid.columns();
    let end = end.min(grid.screen_lines() as i32);
    let top = grid.topmost_line().0.max(end - MAX_LINES);
    let mut out = Vec::new();
    let mut pen = Pen::PLAIN;
    let mut link: Option<Hyperlink> = None;
    let mut link_bytes = 0usize;
    // Pending line breaks: only emitted if more content follows.
    let mut newlines = 0usize;
    let mut started = false;
    for l in top..end {
        let row = &grid[Line(l)];
        let wrapped = cols > 0 && row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let last =
            if wrapped { cols } else { (0..cols).rev().find(|&c| visible(&row[Column(c)])).map_or(0, |c| c + 1) };
        if last > 0 {
            if started {
                for _ in 0..newlines {
                    out.extend_from_slice(b"\r\n");
                }
            }
            newlines = 0;
            started = true;
        }
        for c in 0..last {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let p = Pen::of(cell);
            if p != pen {
                p.write(&mut out);
                pen = p;
            }
            // Images are not saved: their cells are left blank.
            let h = cell.hyperlink().filter(|h| link_bytes < LINKS_MAX && crate::images::cell_image(h.uri()).is_none());
            if h != link {
                let from = out.len();
                write_link(&mut out, h.as_ref());
                link_bytes += out.len() - from;
                link = h;
            }
            // A tab stays in the cell where it started (for copy/paste), but each cell is one
            // column: writing a raw tab would jump to the next tab stop and shift following text.
            let ch = if cell.c < ' ' { ' ' } else { cell.c };
            let mut buf = [0u8; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            for z in cell.zerowidth().unwrap_or(&[]).iter().take(crate::guard::MAX_ZEROWIDTH) {
                out.extend_from_slice(z.encode_utf8(&mut buf).as_bytes());
            }
        }
        if wrapped {
            continue;
        }
        // End of line: reset state so nothing (including background on scroll) bleeds onto the next line.
        if link.take().is_some() {
            write_link(&mut out, None);
        }
        if pen != Pen::PLAIN {
            out.extend_from_slice(b"\x1b[0m");
            pen = Pen::PLAIN;
        }
        newlines += 1;
    }
    if link.is_some() {
        write_link(&mut out, None);
    }
    if pen != Pen::PLAIN {
        out.extend_from_slice(b"\x1b[0m");
    }
    if started {
        out.extend_from_slice(b"\r\n");
    }
    out
}

// ───────────────────────── Claude Code ─────────────────────────

/// Claude Code directories: `CLAUDE_CONFIG_DIR`, if set, followed by `~/.claude`.
pub(crate) fn claude_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(config::home_dir().join(".claude"));
    dirs
}

/// Claude Code conversation owned by any of these processes (the pane's foreground processes).
/// Claude Code writes its active session to `~/.claude/sessions/<pid>.json` while running.
pub fn claude_session(pids: &[i32]) -> Option<String> {
    let dirs = claude_dirs();
    pids.iter().find_map(|pid| {
        dirs.iter().find_map(|d| {
            let text = std::fs::read_to_string(d.join("sessions").join(format!("{pid}.json"))).ok()?;
            json_str(&text, "sessionId").filter(|id| valid_id(id)).map(str::to_string)
        })
    })
}

/// String value of `key` in a flat JSON object (no escapes: session ids never contain them).
pub(crate) fn json_str<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

/// The id is interpolated into a shell command: allow only ASCII alphanumerics, hyphens, and underscores.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Dims;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config as TermConfig;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn term(cols: usize, rows: usize, input: &[u8]) -> Term<VoidListener> {
        let cfg = TermConfig { scrolling_history: 1000, ..Default::default() };
        let mut t = Term::new(cfg, &Dims { cols, rows }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, input);
        t
    }

    fn text<T>(t: &Term<T>) -> Vec<String> {
        let g = t.grid();
        (g.topmost_line().0..g.screen_lines() as i32)
            .map(|l| {
                let row = &g[Line(l)];
                // A tab comes back as a space (see `dump`).
                let ch = |c: usize| if row[Column(c)].c == '\t' { ' ' } else { row[Column(c)].c };
                (0..g.columns()).map(ch).collect::<String>().trim_end().to_string()
            })
            .collect()
    }

    /// Sets the hyperlink once and advances the cursor every other cell: four bytes per emitted URI.
    #[test]
    fn links_cannot_blow_up_the_dump() {
        let row = "x\x1b[C".repeat(50);
        let input = format!("\x1b]8;;http://{}\x1b\\{}", "a".repeat(2000), format!("{row}\r\n").repeat(200));
        let t = term(100, 6, input.as_bytes());
        let out = dump(&t, 6);
        assert!(out.len() < LINKS_MAX + 100_000, "{}", out.len());
        // All text is preserved and the final hyperlink is closed.
        let back = term(100, 6, &out);
        assert_eq!(text(&t).concat().matches('x').count(), text(&back).concat().matches('x').count());
        assert!(back.grid().cursor.template.hyperlink().is_none());
    }

    #[test]
    fn dump_round_trips_text_colors_and_links() {
        let input = b"\x1b[1;31mred\x1b[0m plain\r\n\r\n\x1b[48;5;22m bg \x1b[0m\r\n\x1b]8;;https://x.dev\x1b\\link\x1b]8;;\x1b\\ \xe4\xbd\xa0\xe5\xa5\xbd\r\n";
        let a = term(20, 6, input);
        let cursor = a.grid().cursor.point.line.0;
        let saved = dump(&a, cursor);
        let b = term(20, 6, &saved);
        assert_eq!(text(&a), text(&b));
        assert_eq!(b.grid().cursor.point.line.0, cursor);
        let (ra, rb) = (&a.grid()[Line(0)][Column(0)], &b.grid()[Line(0)][Column(0)]);
        assert_eq!((ra.fg, ra.flags), (rb.fg, rb.flags));
        assert_eq!(a.grid()[Line(2)][Column(1)].bg, b.grid()[Line(2)][Column(1)].bg);
        let link = b.grid()[Line(3)][Column(0)].hyperlink().map(|h| h.uri().to_string());
        assert_eq!(link.as_deref(), Some("https://x.dev"));
    }

    #[test]
    fn tabs_keep_the_columns() {
        let a = term(40, 4, b"bin\t\tlibexec\tx\r\n");
        let saved = dump(&a, a.grid().cursor.point.line.0);
        assert!(!saved.contains(&b'\t'));
        assert_eq!(text(&term(40, 4, &saved)), text(&a));
    }

    #[test]
    fn wrapped_lines_reflow_to_the_new_width() {
        let a = term(10, 4, b"abcdefghijklmno\r\nxyz\r\n");
        let saved = dump(&a, a.grid().cursor.point.line.0);
        assert_eq!(saved, b"abcdefghijklmno\r\nxyz\r\n");
        let b = term(20, 4, &saved);
        assert_eq!(&text(&b)[..2], ["abcdefghijklmno", "xyz"]);
    }

    #[test]
    fn drops_blank_rows_at_the_edges() {
        let a = term(10, 6, b"\r\n\r\nhola\r\n\r\n\r\n");
        assert_eq!(dump(&a, 6), b"hola\r\n");
        assert_eq!(dump(&term(10, 4, b""), 4), b"");
    }

    #[test]
    fn restored_blocks_keep_their_duration_and_stay_out_of_history() {
        let b = BlockState { id: 7, command: Some("ls".into()), exact: true, exit: Some(1), secs: 2.0, started: true };
        let info = block_info(&b, Instant::now());
        assert_eq!(info.duration().map(|d| d.as_secs()), Some(2));
        assert!(info.restored && info.exact && !info.running());
        // Re-saving preserves the command; a leading-space command is not saved.
        assert_eq!(block_state(&info), b);
        let private = block_state(&BlockInfo { private: true, ..info });
        assert_eq!(private, BlockState { command: None, exact: false, ..b });
        // A session saved before commands were recorded verbatim.
        let old: BlockState = toml::from_str("id = 7\ncommand = \"rm -rf a b\"\nsecs = 1.0\nstarted = true").unwrap();
        assert!(!block_info(&old, Instant::now()).exact);
        assert_eq!(info.exit, Some(1));
    }

    #[test]
    fn a_damaged_duration_cannot_crash_the_restore() {
        let now = Instant::now();
        for secs in ["inf", "-inf", "nan", "-1.0", "1e38"] {
            let b: BlockState = toml::from_str(&format!("id = 1\nstarted = true\nsecs = {secs}")).unwrap();
            assert_eq!(block_info(&b, now).duration(), Some(Duration::ZERO), "{secs}");
        }
    }

    #[test]
    fn a_session_that_crashes_every_start_is_set_aside() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        // Without a session there is nothing to count.
        assert!(begin_in(base).unwrap().is_none() && !attempts(base).exists());
        std::fs::create_dir(base.join("session")).unwrap();
        std::fs::write(base.join("session/session.toml"), "version = 1").unwrap();
        // An isolated crash does not lose it, nor do two non-consecutive ones.
        for _ in 0..3 {
            assert!(begin_in(base).unwrap().is_none());
            assert!(begin_in(base).unwrap().is_none());
            std::fs::remove_file(attempts(base)).unwrap();
        }
        for _ in 0..MAX_ATTEMPTS {
            assert!(begin_in(base).unwrap().is_none());
            assert!(load_from(base).unwrap().is_some());
        }
        let aside = begin_in(base).unwrap().unwrap();
        assert_eq!(std::fs::read(aside.join("session.toml")).unwrap(), b"version = 1");
        assert!(load_from(base).unwrap().is_none());
        // The next session starts from scratch.
        assert!(begin_in(base).unwrap().is_none() && !attempts(base).exists());
    }

    #[test]
    fn reads_the_claude_session_id() {
        let json = r#"{"pid":77291,"sessionId":"d8fa8fa6-c2aa-408d-beb5-71637c3c78fb","cwd":"/x"}"#;
        assert_eq!(json_str(json, "sessionId"), Some("d8fa8fa6-c2aa-408d-beb5-71637c3c78fb"));
        assert_eq!(json_str(r#"{"sessionId" : "a b"}"#, "sessionId"), Some("a b"));
        assert!(!valid_id("a b") && !valid_id("$(rm)") && valid_id("d8fa8fa6-c2aa"));
    }

    #[test]
    fn a_pane_resumes_the_conversation_of_its_agent() {
        let node = |claude: Option<&str>, antigravity: Option<&str>| NodeState {
            kind: "term".into(),
            claude: claude.map(str::to_string),
            antigravity: antigravity.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(node(None, None).resume(), None);
        assert_eq!(node(Some("a-1"), None).resume().as_deref(), Some(" claude --resume a-1"));
        assert_eq!(node(None, Some("b-2")).resume().as_deref(), Some(" agy --resume b-2"));
        assert_eq!(node(None, Some("$(rm -rf)")).resume(), None);
        let codex = NodeState { codex: Some("c-3".into()), ..node(None, None) };
        assert_eq!(codex.resume().as_deref(), Some(" codex resume c-3"));
        let latest = |cmd: &str| NodeState { agent_continue: Some(cmd.into()), ..node(None, None) };
        assert_eq!(latest(" opencode --continue").resume().as_deref(), Some(" opencode --continue"));
        assert_eq!(latest(" opencode --continue").continues(), Some(Agent::OpenCode));
        assert_eq!(latest(" opencode --continue; rm -rf ~").resume(), None);
        assert_eq!(latest(" claude --resume").resume(), None);
        assert_eq!(toml::from_str::<NodeState>(&toml::to_string(&codex).unwrap()).unwrap(), codex);
        // Round-trips through TOML, and files from older versions still parse.
        let text = toml::to_string(&node(None, Some("b-2"))).unwrap();
        assert_eq!(toml::from_str::<NodeState>(&text).unwrap(), node(None, Some("b-2")));
        assert_eq!(toml::from_str::<NodeState>("kind = \"term\"\nclaude = \"a-1\"").unwrap(), node(Some("a-1"), None));
    }

    #[test]
    fn local_times_reject_out_of_range_sessions_and_invalid_formats() {
        assert!(local_date(u64::MAX).is_none());
        assert_eq!(local_time(u64::MAX, "%Y"), "");
        assert_eq!(local_time(1_800_000_000, "%"), "");
        assert_eq!(local_time(1_800_000_000, "%Y-%m-%d %H:%M").len(), 16);
        assert_eq!(local_time(1_800_000_000, "%b %d · %H:%M").chars().count(), 14);
    }

    #[test]
    fn no_session_is_distinct_from_a_broken_or_newer_session() {
        let base = tempfile::tempdir().unwrap();
        let load = || load_from(base.path());
        assert!(load().unwrap().is_none());
        let dir = base.path().join("session");
        std::fs::create_dir(&dir).unwrap();
        assert!(load().unwrap().is_none());
        std::fs::write(dir.join("0.ans"), b"keep").unwrap();
        assert!(load().is_err());
        let path = dir.join("session.toml");
        for invalid in ["version =", "version = 999", "version = 1\n[[windows]]\nzoom = nan"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(load().is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
            assert_eq!(std::fs::read(dir.join("0.ans")).unwrap(), b"keep");
        }
        std::fs::write(&path, "version = 1\nsidebar_closed = true").unwrap();
        assert!(load().unwrap().unwrap().sidebar_closed);
    }

    #[test]
    fn a_damaged_flat_layout_cannot_recurse_without_limit() {
        let split = || NodeState { kind: "split".into(), ..Default::default() };
        let term = || NodeState { kind: "term".into(), ..Default::default() };
        let mut t = TabState { nodes: vec![split(), term()], ..Default::default() };
        assert!(!valid_layout(&t));
        t.nodes.push(term());
        assert!(valid_layout(&t));
        t.nodes.push(term());
        assert!(!valid_layout(&t));
        t.nodes = (0..256).map(|_| split()).chain((0..257).map(|_| term())).collect();
        assert!(!valid_layout(&t));
    }

    #[test]
    fn interrupted_session_swap_recovers_before_loading_or_saving_again() {
        let base = tempfile::tempdir().unwrap();
        let cur = base.path().join("session");
        let old = base.path().join("session.old");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("screen.ans"), b"previous").unwrap();
        recover_previous(base.path()).unwrap();
        assert_eq!(std::fs::read(cur.join("screen.ans")).unwrap(), b"previous");

        // If the second rename fails, the session remains immediately available.
        assert!(replace_session(base.path()).is_err());
        assert_eq!(std::fs::read(cur.join("screen.ans")).unwrap(), b"previous");
        let tmp = base.path().join("session.new");
        std::fs::create_dir(&tmp).unwrap();
        std::fs::write(tmp.join("screen.ans"), b"next").unwrap();
        replace_session(base.path()).unwrap();
        assert_eq!(std::fs::read(cur.join("screen.ans")).unwrap(), b"next");
        assert!(!old.exists());
    }

    #[test]
    fn live_save_keeps_only_what_the_session_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("session");
        let node = |screen: &str| NodeState { kind: "term".into(), screen: Some(screen.into()), ..Default::default() };
        let tab = |nodes| TabState { name: None, focused: 0, maximized: None, floats: Vec::new(), nodes };
        let mut s = Session::new();
        s.windows =
            vec![WinState { tabs: vec![tab(vec![node("1-1.ans")]), tab(vec![node("1-2.ans")])], ..Default::default() }];
        s.windows[0].tabs[0].floats.push(FloatState { node: node("1-4.ans"), ..Default::default() });
        let fresh = [("1-1.ans", b'a'), ("1-2.ans", b'b'), ("1-4.ans", b'd')].map(|(name, c)| (name.into(), vec![c]));
        write_live(&dir, &s, &fresh).unwrap();
        // Second save: one terminal changed (new file), the other is unchanged, and an empty tab
        // was closed.
        s.windows[0].tabs[1] = tab(vec![node("1-3.ans")]);
        write_live(&dir, &s, &[("1-3.ans".into(), b"c".to_vec())]).unwrap();
        let mut names: Vec<_> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        crate::sort::ascending(&mut names);
        assert_eq!(names, ["1-1.ans", "1-3.ans", "1-4.ans", "session.toml"]);
        assert_eq!(std::fs::read(dir.join("1-4.ans")).unwrap(), b"d");
        let back: Session = toml::from_str(&std::fs::read_to_string(dir.join("session.toml")).unwrap()).unwrap();
        assert_eq!(back.windows[0].tabs[1].nodes[0].screen.as_deref(), Some("1-3.ans"));
        // Reusing an existing filename does not overwrite it: it fails and the previous session.toml stays intact.
        assert!(write_live(&dir, &s, &[("1-1.ans".into(), b"x".to_vec())]).is_err());
        assert_eq!(std::fs::read(dir.join("1-1.ans")).unwrap(), b"a");
        s.windows[0].tabs[0].floats.clear();
        write_live(&dir, &s, &[]).unwrap();
        assert!(!dir.join("1-4.ans").exists());
    }

    #[test]
    fn session_file_round_trips() {
        let node = NodeState { kind: "term".into(), cwd: Some("/tmp".into()), ..Default::default() };
        let s = Session {
            version: VERSION,
            saved: 1,
            sidebar_closed: true,
            last: Some(Frame { x: 1.0, y: 2.0, w: 3.0, h: 4.0, fullscreen: false }),
            windows: vec![WinState {
                frame: None,
                zoom: 0.0,
                sidebar: 300.0,
                sidebar_closed: true,
                active: 0,
                tabs: vec![TabState {
                    name: Some("Backend".into()),
                    focused: 1,
                    maximized: Some(0),
                    floats: vec![FloatState {
                        node: NodeState { kind: "ports".into(), ..Default::default() },
                        size: [480.0, 300.0],
                        offset: [14.0, 20.0],
                        right: true,
                        pinned: true,
                        ..Default::default()
                    }],
                    nodes: vec![
                        NodeState { kind: "split".into(), horizontal: true, ratio: 0.5, ..Default::default() },
                        node,
                        NodeState { kind: "agents".into(), ..Default::default() },
                    ],
                }],
            }],
        };
        let text = toml::to_string(&s).unwrap();
        let back: Session = toml::from_str(&text).unwrap();
        assert_eq!(back.last, s.last);
        assert_eq!(back.windows[0].tabs[0].nodes, s.windows[0].tabs[0].nodes);
        assert!(back.sidebar_closed && back.windows[0].sidebar_closed);
        // Older sessions omit it: sidebar defaults to open.
        let old: Session = toml::from_str("version = 1\n[[windows]]\nzoom = 0.0\n").unwrap();
        assert!(!old.sidebar_closed && !old.windows[0].sidebar_closed);
    }
}
