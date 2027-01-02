//! A pane = a PTY with its shell + terminal state (alacritty_terminal).

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config as TermConfig, Osc52, TermMode};
#[cfg(unix)]
use alacritty_terminal::tty::{self, Pty};
#[cfg(windows)]
pub mod windows;
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Processor, StdSyncHandler};
use alacritty_terminal::Term;
#[cfg(windows)]
use windows::Pty;
#[cfg(windows)]
pub use windows::{default_shell, process_cwd};
use winit::event_loop::EventLoopProxy;

use crate::agents::{self, Agent};
use crate::config;
use crate::guard;
use crate::images;
use crate::scanner::{ProgramState, ScanEvent, Scanner, STATUS_REPLY};

mod codex;
mod outbox;

use outbox::{Mailbox, PtyInput};

/// Reply to XTVERSION (`CSI > q`): terminal name and version. Claude Code only queries
/// synchronized updates (DECRQM 2026) once the terminal identifies itself this way.
fn version_reply() -> Vec<u8> {
    format!("\x1bP>|midterm {}\x1b\\", crate::version()).into_bytes()
}

#[cfg(unix)]
const ZSHENV: &str = include_str!("../assets/shell/zsh/.zshenv");
#[cfg(unix)]
const ZSH_INTEGRATION: &str = include_str!("../assets/shell/midterm.zsh");
const BASH_INTEGRATION: &str = include_str!("../assets/shell/midterm.bash");
#[cfg(unix)]
const FISH_INTEGRATION: &str = include_str!("../assets/shell/midterm.fish");
const MAX_BLOCKS: usize = 2000;

/// Rows occupied by the first custom prompt above the cursor: the chips row and the blank row
/// below it (see `_midterm_build_prompt` in `midterm.zsh`). The blank row above the chips does
/// not count: at the very top it is removed by `trim_top_blank_rows`.
pub const PROMPT_ROWS: usize = 2;
/// Fade-in duration for the chips of a pane's first prompt.
const PROMPT_FADE_MS: u64 = 120;
/// Frame step during that fade.
const PROMPT_FADE_FRAME_MS: u64 = 16;
/// The scrollbar appears when scrolling, stays steady for this duration…
const SCROLLBAR_HOLD_MS: u64 = 700;
/// …and then fades out over this duration.
const SCROLLBAR_FADE_MS: u64 = 220;

pub enum UserEvent {
    /// New content is available in the pane.
    Wakeup(usize),
    /// The pane's shell has exited.
    Exited(usize),
    /// Emulator events that need the main thread. Sends the mailbox rather than individual events:
    /// no new notice is sent until it is drained.
    Term(usize, Arc<Mailbox>),
    /// New prompt (shell integration).
    Prompt(usize),
    /// A command has finished (or a Claude Code turn).
    CommandDone {
        pane: usize,
        exit: Option<i32>,
        secs: f32,
    },
    /// A pane's activity state changed (its tab indicator).
    Activity,
    /// Git changes loaded for the changes panel.
    Diff(Box<crate::diff::DiffSet>),
    /// A hunk was staged or discarded (message to show), or failed (reason why).
    HunkApplied(u64, Result<String, String>),
    /// A git command ordered from diff panel `u64` (or from the palette) has finished.
    Git(u64, Box<crate::gitrun::Done>),
    /// Branches that did not arrive in time to open menu `id` with them.
    Branches {
        pane: usize,
        id: u64,
        list: Result<Vec<crate::branches::Branch>, String>,
    },
    /// Results of project search `u64` (see `crate::projectsearch`).
    ProjectHits(u64, Vec<crate::projectsearch::Hit>),
    /// Project files loaded for the sidebar (see `crate::filetree`).
    Files(Box<crate::filetree::Loaded>),
    Analysis(u64, u64, Box<crate::analysis::Report>),
    Source(u64, Result<crate::source::Source, String>),
    /// File preview loaded on another thread.
    Peek(Box<crate::peek::Loaded>),
    /// Listening ports loaded on another thread (ports panel).
    Ports(Vec<crate::ports::Port>),
    AgentAccounts(crate::usage::Update),
    /// Processes loaded on another thread (processes panel).
    Procs(Box<crate::procs::Snapshot>),
    /// An agent's macOS notification was clicked: jump to its pane.
    FocusPane(usize),
    /// Global Quake/dropdown hotkey was pressed.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    QuakeToggle,
    /// The pane's agent (OSC 7501) is now waiting for the user: a permission, a question…
    AgentWaiting(usize),
    /// The pane's agent has finished a turn.
    AgentDone {
        pane: usize,
        ok: bool,
        secs: f32,
    },
    /// Files (or a folder) picked in the macOS dialog from the home screen.
    /// `pane`: its home screen; if `None`, opens a new session in the folder.
    Picked {
        pane: Option<usize>,
        folder: bool,
        paths: Vec<std::path::PathBuf>,
    },
    /// Something happened in the pane's browser (see `crate::web`).
    Web(usize, crate::web::Event),
    /// Cropped screenshot and "Point & Ask" context ready to inject into the agent.
    WebPickReady {
        pane: usize,
        prompt: String,
    },
    /// Ports of processes spawned by panes (to auto-open their dev servers).
    WebPorts(Vec<crate::ports::Port>),
    /// Voice dictation event for session `u64` (see `crate::voice`).
    #[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
    Voice(u64, crate::voice::Event),
    /// An agent called a midterm tool (see `crate::mcp`).
    Mcp(Box<crate::mcp::Call>),
    /// midterm has been registered as an MCP server in these agents (see `crate::mcpsetup`).
    McpConnected(Vec<crate::agents::Agent>),
    /// Agents that were upgraded, along with their release notes (see `crate::updates`).
    AgentsUpdated(Vec<crate::updates::Updated>),
    /// Midterm app updates (see `crate::appupdate`).
    AppUpdate(crate::appupdate::Event),
    /// Agent usage loaded on another thread (see `crate::stats`).
    Stats(Box<crate::stats::Data>),
    /// Usage over the last 7 days to sort terminals in the sidebar.
    SidebarUsage(crate::stats::WeekUsage),
    /// Available models for an agent loaded in the background (see `crate::models`).
    HomeModels(crate::agents::Agent, Vec<crate::models::ModelOption>),
    /// Summary title of an Antigravity conversation loaded in the background (see `crate::goal`).
    AgentTopic(usize, String, Option<String>),
    /// Codex conversation of a pane, looked up in the background (see `crate::codexresume`).
    CodexThread(usize, u64, Option<String>),
    /// Item clicked in the macOS menu bar (see `crate::menu`).
    #[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
    Menu(crate::menu::MenuAction),
    /// Mobile remote control event (see `crate::remote`).
    Remote(Box<crate::remote::Pending>),
}

#[derive(Clone)]
pub struct EventProxy {
    pane: usize,
    proxy: EventLoopProxy<UserEvent>,
    tx: PtyInput,
    mailbox: Arc<Mailbox>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        match event {
            // Terminal replies (DA, cursor position…) go straight back to the PTY.
            Event::PtyWrite(s) => self.tx.reply(s),
            Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {},
            other => {
                if self.mailbox.push(other) {
                    let _ = self.proxy.send_event(UserEvent::Term(self.pane, self.mailbox.clone()));
                }
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dims {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Debug, Clone)]
pub struct BlockInfo {
    pub id: u64,
    pub command: Option<String>,
    /// `command` is the exact command that was executed (see `ScanEvent::CommandStart`). Otherwise it
    /// is suitable for display but not for re-running.
    pub exact: bool,
    pub started: Option<Instant>,
    pub finished: Option<Instant>,
    pub exit: Option<i32>,
    /// Started with a space: excluded from the history menu and not saved with the session.
    pub private: bool,
    /// Came from the previous session (see `restore::block_info`).
    pub restored: bool,
    /// Launched from the home screen: its prompt and command were wiped at startup, so it
    /// has no mark and everything in the terminal belongs to it.
    pub bare: bool,
}

impl BlockInfo {
    pub fn duration(&self) -> Option<Duration> {
        Some(self.finished?.duration_since(self.started?))
    }
    pub fn running(&self) -> bool {
        self.started.is_some() && self.finished.is_none()
    }
}

/// What the pane is doing, for the tab indicator. The ordering defines priority when merging
/// multiple panes: waiting for the user takes precedence over working.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Activity {
    #[default]
    Idle,
    Busy,
    /// An agent is waiting for the user (a permission, a question…).
    Waiting,
}

impl Activity {
    fn from_u8(v: u8) -> Activity {
        match v {
            1 => Activity::Busy,
            2 => Activity::Waiting,
            _ => Activity::Idle,
        }
    }
}

/// If the program reports its own state (Claude Code), that wins; otherwise fall back to a
/// progress bar or a running command. Full-screen programs (vim, htop, less…) wait for user
/// input, so they do not count as busy.
fn activity_of(program: &[(String, ProgramState)], progress: bool, running: bool, alt_screen: bool) -> Activity {
    if !program.is_empty() {
        let any = |st| program.iter().any(|(_, s)| *s == st);
        return if any(ProgramState::Blocked) {
            Activity::Waiting
        } else if any(ProgramState::Working) {
            Activity::Busy
        } else {
            Activity::Idle
        };
    }
    if progress || (running && !alt_screen) {
        Activity::Busy
    } else {
        Activity::Idle
    }
}

pub struct Shared {
    pub term: Term<EventProxy>,
    pub blocks: VecDeque<BlockInfo>,
    /// The shell is currently displaying the prompt (between 133;A and 133;C).
    pub at_prompt: bool,
    /// We have received shell integration marks at least once.
    pub integration: bool,
    /// Where user input starts (133;B), relative to the prompt's first row:
    /// (rows, column). See `history::typed_text`.
    pub input_at: Option<(i32, usize)>,
    /// State published by the foreground program (OSC 7501), per task: "" is the main task.
    pub program: Vec<(String, ProgramState)>,
    /// When the main task started working (for turn duration).
    pub program_since: Option<Instant>,
    /// How long the main task's last finished turn took (if we saw it start).
    pub program_turn: Option<Duration>,
    /// A progress bar is active (OSC 9;4).
    pub progress: bool,
    /// Self-reported program info (OSC 7501) for the agents panel: app identity,
    /// what the main task is doing, what it is waiting on, and when its state last changed.
    pub program_app: Option<String>,
    pub program_msg: Option<String>,
    pub program_kind: Option<String>,
    pub program_changed: Option<Instant>,
    /// The conversation Codex said it is running, and its process (see `codexresume`).
    pub codex: Option<(i32, String)>,
    /// Last time the program wrote output (used to tell if a non-reporting agent is working).
    pub last_output: Option<Instant>,
    /// Newly opened pane waiting for the custom prompt: while the screen is still empty, the
    /// cursor is already drawn where the prompt will place it so its arrival causes no jump.
    pub reserve_prompt: bool,
    /// Upper bound known to contain no block marks (see `blocks::AboveHint`).
    pub above_hint: crate::blocks::HintCell,
    /// Block of the "Session restored" banner, if the pane was restored from a previous session.
    pub restored_banner: Option<u64>,
    /// The home screen launched an agent in this shell (timestamp): until it starts, the
    /// terminal is not rendered, and once it starts the shell output (prompt and command)
    /// is wiped so only the agent is visible. See `veiled`.
    pub veil: Option<Instant>,
    /// The pane has focus: its window is focused and it is the active pane in the active tab
    /// (see `Pane::set_focus`).
    pub focused: bool,
    /// Images shown by the cells (see `images`).
    pub images: images::ImageStore,
    /// Cell size in pixels: how many cells an image takes.
    pub cell: (f32, f32),
}

/// Maximum time to hide the pane while waiting for the agent to start (the shell may take
/// a moment to be ready, see `PROMPT_WAIT` in `app/homeglue.rs`); after that, show whatever is there.
const VEIL_MAX: Duration = Duration::from_secs(6);

impl Shared {
    /// The pane is hidden: waiting for the agent launched from the home screen to start.
    pub fn veiled(&self) -> bool {
        self.veil.is_some_and(|t| t.elapsed() < VEIL_MAX)
    }

    pub fn block(&self, id: u64) -> Option<&BlockInfo> {
        let i = self.blocks.binary_search_by_key(&id, |b| b.id).ok()?;
        self.blocks.get(i)
    }

    fn block_mut(&mut self, id: u64) -> &mut BlockInfo {
        match self.blocks.binary_search_by_key(&id, |b| b.id) {
            Ok(i) => &mut self.blocks[i],
            Err(i) => {
                let b = BlockInfo {
                    id,
                    command: None,
                    exact: false,
                    started: None,
                    finished: None,
                    exit: None,
                    private: false,
                    restored: false,
                    bare: false,
                };
                self.blocks.insert(i, b);
                &mut self.blocks[i]
            },
        }
    }

    /// The shell is waiting for a command: typed input (and Enter) goes to it. With something
    /// running (`ssh`, an editor, a REPL), that program would consume the input instead.
    pub fn ready(&self) -> bool {
        self.integration && self.at_prompt && !self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Last finished block (the "last command").
    pub fn last_finished(&self) -> Option<&BlockInfo> {
        self.blocks.iter().rev().find(|b| b.finished.is_some())
    }

    /// Currently running command, if any.
    pub fn running(&self) -> Option<&BlockInfo> {
        self.blocks.back().filter(|b| b.running())
    }

    pub fn activity(&self) -> Activity {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        activity_of(&self.program, self.progress, self.running().is_some(), alt)
    }

    /// The program that was reporting its state has exited: forget what it reported.
    fn forget_program(&mut self) {
        self.program.clear();
        self.program_since = None;
        self.program_turn = None;
        self.progress = false;
        self.program_app = None;
        self.program_msg = None;
        self.program_kind = None;
        self.program_changed = None;
    }

    /// At least one task is waiting for the user.
    fn blocked(&self) -> bool {
        self.program.iter().any(|(_, s)| *s == ProgramState::Blocked)
    }

    /// Records a task's state. Returns `Some((ok, secs))` if the main task just finished a turn.
    fn set_status(&mut self, task: String, state: ProgramState) -> Option<(bool, f32)> {
        let mut finished = None;
        if task.is_empty() {
            let prev = self.program.iter().find(|(t, _)| t.is_empty()).map(|(_, s)| *s);
            if prev != Some(state) {
                self.program_changed = Some(Instant::now());
            }
            if state == ProgramState::Working && prev != Some(ProgramState::Working) {
                self.program_since = Some(Instant::now());
                self.program_turn = None;
            } else if state != ProgramState::Working {
                // Only if we saw it working: resuming a session reports `done` right away.
                if let Some(since) = self.program_since.take() {
                    if matches!(state, ProgramState::Done | ProgramState::Error) {
                        let turn = since.elapsed();
                        self.program_turn = Some(turn);
                        finished = Some((state == ProgramState::Done, turn.as_secs_f32()));
                    }
                }
            }
        }
        match self.program.iter_mut().find(|(t, _)| *t == task) {
            Some(entry) => entry.1 = state,
            None => {
                // Capped: arbitrary output could emit `7501` with endless new ids, and this list
                // is scanned on every event (while holding the lock) and on every frame.
                if self.program.len() >= MAX_TASKS {
                    if let Some(i) = self.program.iter().position(|(t, _)| !t.is_empty()) {
                        self.program.remove(i);
                    }
                }
                self.program.push((task, state));
            },
        }
        finished
    }
}

/// Active integration flag, running command (block and text), and self-reported app name:
/// what `Pane::label_meta` reads from `Shared`.
pub type LabelMeta = (bool, Option<(u64, Option<String>)>, Option<String>);

pub struct SpawnOptions {
    pub cwd: Option<PathBuf>,
    pub shell: Option<String>,
    pub integration: bool,
    /// Midterm's custom prompt (only with zsh integration).
    #[cfg(unix)]
    pub prompt: bool,
    /// History autosuggestions as you type (only with zsh integration).
    #[cfg(unix)]
    pub autosuggest: bool,
    pub scrollback: usize,
    pub cursor: CursorShape,
    pub cursor_blink: bool,
    /// Whether dark theme is active when opening the pane (zsh highlighting picks its green from this).
    #[cfg(unix)]
    pub dark: bool,
    /// Previous session's terminal contents (see `restore`).
    pub restore: Option<crate::restore::Restored>,
}

pub struct Pane {
    pub shared: Arc<FairMutex<Shared>>,
    tx: PtyInput,
    /// Dropped on another thread (see `Drop for Pane`): always `Some` until then.
    pty: Option<Pty>,
    pub dirty: Arc<AtomicBool>,
    /// Pane `Activity`; written by the reader thread.
    activity: Arc<AtomicU8>,
    /// Whether the program reports its state (`Shared::program` is non-empty); written by the reader thread.
    reports: Arc<AtomicBool>,
    /// Increments when the shell or program reports something (prompt, command, status): until
    /// then the cached label metadata remains valid (see `label_meta`).
    meta_stamp: Arc<AtomicU64>,
    meta: std::cell::RefCell<Option<(u64, LabelMeta)>>,
    pub dims: Dims,
    /// Title set by the program (OSC 0/2), with any animated spinner stripped (`clean_title`).
    pub title: Option<String>,
    /// Block that was running when `title` was set: if it is still running, the title belongs to
    /// that program (Claude Code sets the session topic) and is more informative than the command.
    pub title_block: Option<u64>,
    /// Current directory name ("midterm", "~" for home), for the agents panel.
    pub cwd_label: String,
    /// Current directory path with home abbreviated ("~/Dev/midterm"), for the tab.
    pub cwd_path: String,
    pub selected_block: Option<u64>,
    pub scroll_accum: f64,
    pub shell_name: String,
    #[cfg(windows)]
    pub profile: Option<String>,
    /// Agent owning the terminal (Claude Code, Codex…), for the tab logo.
    pub agent: Option<Agent>,
    probe: Option<Probe>,
    /// Claude Code `/goal` objective, when it stops summarizing the topic in the title.
    pub goal: crate::goal::GoalWatch,
    /// Codex conversation deduced from the title (see `codex_thread`).
    codex: std::cell::RefCell<crate::codexresume::Watch>,
    /// A command finished while the pane was folded: `true` if it succeeded.
    pub done_folded: Option<bool>,
    /// The shell renders midterm's custom prompt (zsh with integration).
    own_prompt: bool,
    /// When the first prompt arrived, for fading in its chips.
    prompt_since: Option<Instant>,
    /// Last scrollback movement, to briefly show the scrollbar.
    scrolled_at: Option<Instant>,
}

/// Delay before `deliver_prompt` sends Enter after the pasted text.
const PASTE_SETTLE: Duration = Duration::from_millis(35);

/// Writes a message and its Enter (see `Pane::send_prompt`). Does not write while the agent is
/// waiting on a permission prompt: Codex ignores pasted text and treats Enter as "yes", so a
/// "don't do it" message would approve the command. `blocked` is checked right before each write,
/// including Enter: if a prompt pops up in between, the text stays unsent in the agent's input.
fn deliver_prompt(
    text: &str,
    bracketed: bool,
    send: impl Fn(Vec<u8>) -> bool + Send + 'static,
    blocked: impl Fn() -> bool + Send + 'static,
) -> bool {
    let text = crate::input::plain_text(text);
    if text.is_empty() {
        return true;
    }
    if blocked() {
        return false;
    }
    if !bracketed {
        return send(format!("{text}\r").into_bytes());
    }
    let sent = send(format!("\x1b[200~{text}\x1b[201~").into_bytes());
    std::thread::spawn(move || {
        std::thread::sleep(PASTE_SETTLE);
        if !blocked() {
            send(vec![b'\r']);
        }
    });
    sent
}

/// Whether what is written to a pane reaches an agent and not the shell. `agent`: one is detected or
/// reported its state, which outlives it until the next prompt, or forever in a shell without
/// integration. `foreground`: a program other than the shell owns the terminal, if the system can
/// tell. `replaced`: the shell itself became the agent (`exec claude`), which keeps its pid.
fn agent_reads(agent: bool, at_prompt: bool, foreground: Option<bool>, replaced: impl FnOnce() -> bool) -> bool {
    agent && foreground.map_or(!at_prompt, |program| program || replaced())
}

/// Program tasks (`OSC 7501` with `id=`) tracked simultaneously; the oldest ones are dropped.
const MAX_TASKS: usize = 64;

/// Grace period for the shell to exit after SIGHUP (history, `zshexit`…) before SIGKILL.
pub const HANGUP_GRACE: Duration = Duration::from_secs(3);

#[cfg(unix)]
impl Drop for Pane {
    /// Dropping alacritty's PTY sends SIGHUP to the shell and waits for it to exit. On the main
    /// thread, a slow-exiting shell froze the app when closing a tab, and one ignoring SIGHUP
    /// (`trap '' HUP`) left the app alive with no windows after ⌘Q (winit closes windows before
    /// calling `exiting`). SIGHUP is sent immediately; waiting happens on a helper thread that
    /// kills it after `HANGUP_GRACE`. On app exit we do not wait here: see `os::close_leftovers`.
    fn drop(&mut self) {
        let Some(pty) = self.pty.take() else { return };
        // The shell is our child and has not been reaped (only `pty` reaps it): the pid is still valid.
        let pid = rustix::process::Pid::from_child(pty.child());
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::HUP);
        let close = move || {
            let until = Instant::now() + HANGUP_GRACE;
            while !exited(pid) {
                if Instant::now() >= until {
                    // Even if dead and unreaped, the pid still belongs to it.
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // Repeats SIGHUP and reaps it: it has already exited (or just received SIGKILL).
            drop(pty);
        };
        // If spawning the thread fails, closing (and waiting) runs on the current thread.
        let _ = std::thread::Builder::new().name("pty-close".into()).stack_size(64 * 1024).spawn(close);
    }
}

/// Has child process `pid` exited? Without reaping (`WNOWAIT`): `Pty` reaps it on drop.
#[cfg(unix)]
fn exited(pid: rustix::process::Pid) -> bool {
    use rustix::process::{waitid, WaitId, WaitIdOptions};
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    // On error (already reaped, not a child), there is nothing left to wait for either.
    !matches!(waitid(WaitId::Pid(pid), options), Ok(None))
}

/// Last observed foreground process group (see `Pane::refresh_agent`).
struct Probe {
    pgid: i32,
    since: Instant,
    last: Instant,
}

const AGENT_RETRY_FOR: Duration = Duration::from_secs(10);
const AGENT_RETRY_EVERY: Duration = Duration::from_millis(500);

/// `blink`: cursor blinks unless the program requests a steady one (DECSCUSR or `CSI ?12l`).
pub fn term_config(scrollback: usize, cursor: CursorShape, blink: bool) -> TermConfig {
    TermConfig {
        scrolling_history: scrollback,
        default_cursor_style: CursorStyle { shape: cursor, blinking: blink },
        // Alacritty only emits the request. The App checks permission before reading or replying.
        osc52: Osc52::CopyPaste,
        kitty_keyboard: true,
        ..Default::default()
    }
}

fn pane_term<T: EventListener>(config: TermConfig, dims: &Dims, listener: T, screen: &[u8]) -> Term<T> {
    if screen.is_empty() {
        return Term::new(config, dims, listener);
    }
    // Replaying the saved screen must never copy to or query the clipboard.
    let replay = TermConfig { osc52: Osc52::Disabled, ..config.clone() };
    let mut term = Term::new(replay, dims, listener);
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    guard::advance(&mut parser, &mut term, screen);
    term.set_options(config);
    term
}

impl Pane {
    pub fn spawn(
        id: usize,
        opts: SpawnOptions,
        dims: Dims,
        cell: (f32, f32),
        proxy: EventLoopProxy<UserEvent>,
    ) -> std::io::Result<Pane> {
        let (tx, queue) = PtyInput::new();
        let listener = EventProxy { pane: id, proxy: proxy.clone(), tx: tx.clone(), mailbox: Default::default() };
        // Previous session output is replayed before the shell starts so its prompt appears below.
        // New blocks continue numbering after restored ones (their marks live in the text).
        let screen = opts.restore.as_ref().map(|r| r.screen.as_slice()).unwrap_or_default();
        let term = pane_term(term_config(opts.scrollback, opts.cursor, opts.cursor_blink), &dims, listener, screen);
        let mut blocks = VecDeque::new();
        let mut first_block = 1;
        let restored = !screen.is_empty();
        if let Some(r) = &opts.restore {
            let now = Instant::now();
            blocks = r.blocks.iter().map(|b| crate::restore::block_info(b, now)).collect();
            first_block = blocks.iter().map(|b: &BlockInfo| b.id + 1).max().unwrap_or(1);
        }
        let shared = Arc::new(FairMutex::new(Shared {
            term,
            blocks,
            at_prompt: false,
            integration: false,
            input_at: None,
            program: Vec::new(),
            program_since: None,
            program_turn: None,
            progress: false,
            program_app: None,
            program_msg: None,
            program_kind: None,
            program_changed: None,
            codex: None,
            last_output: None,
            reserve_prompt: false,
            above_hint: Default::default(),
            restored_banner: opts.restore.as_ref().and_then(|r| r.banner),
            veil: None,
            focused: false,
            images: Default::default(),
            cell,
        }));

        let shell = opts.shell.clone().unwrap_or_else(default_shell);
        #[cfg(unix)]
        let shell_name = shell.rsplit('/').next().unwrap_or("sh").to_string();

        #[cfg(windows)]
        let own_prompt = false;
        #[cfg(unix)]
        let mut own_prompt = false;
        let mut env = HashMap::new();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env.insert("TERM_PROGRAM".into(), "midterm".into());
        env.insert("TERM_PROGRAM_VERSION".into(), crate::version().into());
        // Claude Code only enables synchronized output (2026) and scroll regions (DECSTBM) on
        // terminals it recognizes via `TERM_PROGRAM`, and decides DECSTBM at startup from env
        // alone. Both work here (the engine is Alacritty's, which is on its allowlist). This is
        // an internal variable: if it changes, the XTVERSION reply still enables mode 2026.
        env.insert("CLAUDE_CODE_FORCE_SYNC_OUTPUT".into(), "1".into());
        // Programs using supports-hyperlinks (including Claude Code) only emit OSC 8 links to
        // known terminals; without this, Claude Code renders markdown links as "text (url)" and
        // does not link `#123` or `[Image #1]`. Respect the user's setting if already set.
        if std::env::var_os("FORCE_HYPERLINK").is_none() {
            env.insert("FORCE_HYPERLINK".into(), "1".into());
        }
        // Midterm's MCP tools for agents (`midterm mcp` connects here).
        if let Some(sock) = crate::mcp::socket_path() {
            env.insert(crate::mcp::ENV.into(), sock.to_string_lossy().into_owned());
        }
        if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
            env.insert("LANG".into(), default_lang().to_string());
        }
        // Key used by shell integration to sign each block's command (`133;C;k=…;cmdline_url=…`):
        // without it, arbitrary output (`cat`, `git log`, a remote ssh host) could inject a command
        // into ↑ history and "Re-run last". Always set, including for manual integration loading;
        // the script stores it in a non-exported variable and unsets it.
        let mark_key = mark_key();
        env.insert("MIDTERM_KEY".into(), mark_key.clone());
        // With this other one Codex signs how to resume its conversation (see `codexresume`). One
        // per pane, overriding any from the terminal midterm was launched from.
        let resume_key = self::mark_key();
        env.insert(crate::codexresume::TOKEN_ENV.into(), resume_key.clone());
        let cwd = opts.cwd.filter(|p| p.is_dir()).or_else(|| Some(config::home_dir()));
        #[cfg(unix)]
        let (pty, reader, writer) = {
            let mut args = vec!["-l".to_string()];
            if opts.integration && shell_name == "bash" && bash_is_modern(&shell) {
                if let Some(script) = shell_integration_files().map(|f| f.bash) {
                    args = bash_integration(&script, opts.restore.as_ref().and_then(|r| r.run.as_deref()), &mut env);
                }
            }
            if opts.integration && shell_name == "fish" {
                if let Some(script) = shell_integration_files().map(|f| f.fish) {
                    if let Some(cmd) = opts.restore.as_ref().and_then(|r| r.run.as_deref()) {
                        env.insert("MIDTERM_RUN".into(), cmd.into());
                    }
                    let src = crate::input::quoted(&script.to_string_lossy());
                    args = vec!["-l".into(), "--init-command".into(), format!("source {src}")];
                }
            }
            if opts.integration && shell_name == "zsh" {
                if let Some(ShellFiles { zdotdir, zsh: script, .. }) = shell_integration_files() {
                    if let Some(orig) = std::env::var_os("ZDOTDIR") {
                        env.insert("MIDTERM_ORIG_ZDOTDIR".into(), orig.to_string_lossy().into_owned());
                    }
                    env.insert("ZDOTDIR".into(), zdotdir.to_string_lossy().into_owned());
                    env.insert("MIDTERM_SHELL_INTEGRATION".into(), script.to_string_lossy().into_owned());
                    if opts.prompt {
                        env.insert("MIDTERM_PROMPT".into(), "1".into());
                        own_prompt = true;
                    }
                    env.insert("MIDTERM_THEME".into(), if opts.dark { "dark" } else { "light" }.into());
                    if let Some(cmd) = opts.restore.as_ref().and_then(|r| r.run.as_deref()) {
                        env.insert("MIDTERM_RUN".into(), cmd.into());
                    }
                    if opts.autosuggest {
                        env.insert("MIDTERM_AUTOSUGGEST".into(), "1".into());
                    }
                }
            }

            let options = tty::Options {
                shell: Some(tty::Shell::new(shell, args)),
                working_directory: cwd,
                env,
                ..Default::default()
            };
            let pty = tty::new(&options, window_size(dims, cell), id as u64)?;

            // alacritty leaves the fd in non-blocking mode; we use blocking threads.
            if let Ok(flags) = rustix::fs::fcntl_getfl(pty.file()) {
                let _ = rustix::fs::fcntl_setfl(pty.file(), flags - rustix::fs::OFlags::NONBLOCK);
            }
            let writer = pty.file().try_clone()?;
            let reader = pty.file().try_clone()?;
            (pty, reader, writer)
        };
        #[cfg(windows)]
        let (pty, reader, writer, shell_name) = Pty::spawn(
            &shell,
            cwd.as_deref().unwrap_or_else(|| Path::new(".")),
            opts.integration,
            opts.restore.as_ref().and_then(|r| r.run.as_deref()),
            env,
            window_size(dims, cell),
        )?;
        shared.lock().reserve_prompt = own_prompt && !restored;
        let dirty = Arc::new(AtomicBool::new(false));
        let activity = Arc::new(AtomicU8::new(Activity::Idle as u8));
        let reports = Arc::new(AtomicBool::new(false));
        let meta_stamp = Arc::new(AtomicU64::new(0));

        std::thread::Builder::new().name(format!("pty-write-{id}")).stack_size(64 * 1024).spawn(move || {
            queue.run(writer);
        })?;

        {
            let shared = shared.clone();
            let dirty = dirty.clone();
            let activity = (activity.clone(), reports.clone(), meta_stamp.clone());
            let reply = tx.clone();
            // Reading from the PTY and parsing run on separate threads: the kernel delivers output in
            // 1 KB chunks, and running both serially forced each chunk to wait on the previous one.
            let inbox = Arc::new(Inbox::default());
            #[cfg(windows)]
            let directory = pty.directory.clone();
            let feeder = inbox.clone();
            #[cfg(target_os = "linux")]
            let shell = ShellExit::watch(rustix::process::Pid::from_child(pty.child()));
            std::thread::Builder::new().name(format!("pty-read-{id}")).stack_size(64 * 1024).spawn(move || {
                pty_reader(
                    reader,
                    #[cfg(target_os = "linux")]
                    shell,
                    &feeder,
                )
            })?;
            std::thread::Builder::new().name(format!("pty-parse-{id}")).stack_size(256 * 1024).spawn(move || {
                reader_loop(
                    id,
                    #[cfg(windows)]
                    directory,
                    (first_block, mark_key, resume_key),
                    &inbox,
                    shared,
                    dirty,
                    activity,
                    reply,
                    proxy,
                )
            })?;
        }

        Ok(Pane {
            shared,
            tx,
            pty: Some(pty),
            dirty,
            activity,
            reports,
            meta_stamp,
            meta: Default::default(),
            dims,
            title: None,
            title_block: None,
            cwd_label: String::new(),
            cwd_path: String::new(),
            selected_block: None,
            done_folded: None,
            scroll_accum: 0.0,
            shell_name,
            #[cfg(windows)]
            profile: windows::restorable(&shell).then_some(shell),
            agent: None,
            probe: None,
            goal: Default::default(),
            codex: Default::default(),
            own_prompt,
            prompt_since: None,
            scrolled_at: None,
        })
    }

    /// A prompt arrived: if it is the first custom prompt, start fading in its chips.
    pub fn prompt_arrived(&mut self) {
        if self.own_prompt && self.prompt_since.is_none() {
            self.prompt_since = Some(Instant::now());
        }
    }

    /// Current step of the first prompt fade and when the next one is due, or `None` if done.
    pub fn prompt_fade(&self) -> Option<(u64, Instant)> {
        let since = self.prompt_since.filter(|_| !crate::anim::off())?;
        let ms = since.elapsed().as_millis() as u64;
        (ms < PROMPT_FADE_MS).then(|| {
            let step = ms / PROMPT_FADE_FRAME_MS;
            (step, since + Duration::from_millis((step + 1) * PROMPT_FADE_FRAME_MS))
        })
    }

    /// Opacity of the prompt chips (1 = fully opaque), with an ease-out curve.
    pub fn prompt_alpha(&self) -> f32 {
        let Some((step, _)) = self.prompt_fade() else { return 1.0 };
        let x = ((step + 1) * PROMPT_FADE_FRAME_MS) as f32 / PROMPT_FADE_MS as f32;
        1.0 - (1.0 - x.min(1.0)).powi(3)
    }

    /// Scrollback moved: show (or keep showing) the scrollbar.
    pub fn scrolled(&mut self) {
        self.scrolled_at = Some(Instant::now());
    }

    /// Scrollbar phase (0 while steady, then one per fade frame) and when the next step is due,
    /// or `None` once hidden.
    pub fn scrollbar(&self) -> Option<(u64, Instant)> {
        let since = self.scrolled_at?;
        let ms = since.elapsed().as_millis() as u64;
        let fade = ms.checked_sub(SCROLLBAR_HOLD_MS);
        match fade {
            None => Some((0, since + Duration::from_millis(SCROLLBAR_HOLD_MS))),
            // With animations disabled, hide immediately without fading.
            Some(f) if f < SCROLLBAR_FADE_MS && !crate::anim::off() => {
                let step = f / PROMPT_FADE_FRAME_MS + 1;
                Some((step, since + Duration::from_millis(SCROLLBAR_HOLD_MS + step * PROMPT_FADE_FRAME_MS)))
            },
            Some(_) => None,
        }
    }

    /// Scrollbar opacity (0 = hidden), with an ease-out curve.
    pub fn scrollbar_alpha(&self) -> f32 {
        match self.scrollbar() {
            None => 0.0,
            Some((0, _)) => 1.0,
            Some((step, _)) => {
                let x = (step * PROMPT_FADE_FRAME_MS) as f32 / SCROLLBAR_FADE_MS as f32;
                (1.0 - x.min(1.0)).powi(2)
            },
        }
    }

    /// The program is reading a password: the terminal disables echo and reads line by line
    /// (`sudo`, `ssh`, `read -s`). Editors and the shell itself disable echo too, but read
    /// key by key.
    #[cfg(windows)]
    pub fn reading_secret(&self) -> bool {
        // ConPTY does not expose echo mode. Hide keystrokes outside a known prompt.
        !self.shared.lock().at_prompt
    }

    #[cfg(unix)]
    pub fn reading_secret(&self) -> bool {
        use rustix::termios::LocalModes;
        rustix::termios::tcgetattr(self.pty().file())
            .is_ok_and(|t| !t.local_modes.contains(LocalModes::ECHO) && t.local_modes.contains(LocalModes::ICANON))
    }

    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.tx.send(bytes);
        }
    }

    /// Replies to a program query. Dropped if the program isn't reading input (see `PtyInput::reply`).
    pub fn reply(&self, bytes: impl Into<Vec<u8>>) {
        self.tx.reply(bytes);
    }

    /// Sends a complete (possibly multiline) prompt to the pane's agent or shell and presses Enter.
    /// If the app uses bracketed paste (Claude Code, Codex…), sends the pasted block and, after a
    /// short pause, `\r` to submit it. When the agent is waiting for a permission or reply, sends
    /// nothing and returns `false` (see `deliver_prompt`).
    pub fn send_prompt(&self, text: &str) -> bool {
        let bracketed = self.shared.lock().term.mode().contains(TermMode::BRACKETED_PASTE);
        let shared = self.shared.clone();
        let tx = self.tx.clone();
        deliver_prompt(text, bracketed, move |bytes| tx.send(bytes), move || shared.lock().blocked())
    }

    /// The pane's program reports it is waiting for the user: a permission, a question…
    pub fn waiting(&self) -> bool {
        self.shared.lock().blocked()
    }

    /// A non-reporting agent is running and the screen looks like it is asking something (see `asking`).
    pub fn may_be_asking(&self) -> bool {
        let s = self.shared.lock();
        self.agent.is_some() && s.program.is_empty() && crate::asking::on_screen(&s.term)
    }

    /// The pane gains or loses focus. If the program enabled focus reporting (mode 1004), notify
    /// it as other terminals do on tab/pane switches: unfocused Claude Code animates at half
    /// rate, keeps its title steady, and skips precomputing the next prompt suggestion.
    pub fn set_focus(&self, focused: bool) {
        let mut s = self.shared.lock();
        s.focused = focused;
        // While holding the lock so this cannot race with the reader thread's `CSI O` (`report_blur`).
        if s.term.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.write(if focused { &b"\x1b[I"[..] } else { b"\x1b[O" });
        }
    }

    pub fn resize(&mut self, dims: Dims, cell: (f32, f32)) {
        if dims == self.dims {
            return;
        }
        self.dims = dims;
        let mut s = self.shared.lock();
        s.cell = cell;
        s.term.resize(dims);
        // Reflowing lines shifts row positions.
        s.above_hint.set(None);
        drop(s);
        if let Some(pty) = self.pty.as_mut() {
            pty.on_resize(window_size(dims, cell));
        }
    }

    pub fn activity(&self) -> Activity {
        Activity::from_u8(self.activity.load(Ordering::Acquire))
    }

    /// Terminal metadata needed by the tab label. Only locks to refresh it if a shell or program
    /// mark arrived since last read: labels are queried every frame and under heavy output every
    /// lock acquisition stalls.
    pub fn label_meta(&self) -> LabelMeta {
        let stamp = self.meta_stamp.load(Ordering::Acquire);
        if let Some((at, meta)) = &*self.meta.borrow() {
            if *at == stamp {
                return meta.clone();
            }
        }
        let meta = {
            let s = self.shared.lock();
            (s.integration, s.running().map(|b| (b.id, b.command.clone())), s.program_app.clone())
        };
        *self.meta.borrow_mut() = Some((stamp, meta.clone()));
        meta
    }

    /// Could this pane have an agent? Either one was detected by process or the program reports
    /// its state. Otherwise `agentstatus::status` would return nothing and there is no need to
    /// lock the terminal to check (called every frame for every pane).
    pub fn may_have_agent(&self) -> bool {
        self.agent.is_some() || self.reports.load(Ordering::Acquire)
    }

    pub fn pid(&self) -> u32 {
        #[cfg(unix)]
        return self.pty().child().id();
        #[cfg(windows)]
        self.pty().pid()
    }

    fn pty(&self) -> &Pty {
        self.pty.as_ref().expect("el PTY solo se suelta en `drop`")
    }

    fn foreground(&self) -> Option<i32> {
        #[cfg(unix)]
        return agents::foreground_pgid(self.pty().file());
        #[cfg(windows)]
        self.pty().foreground()
    }

    /// Is there a foreground process other than the shell? Uses only `tcgetpgrp`, no PID enumeration.
    pub fn has_foreground_process(&self) -> bool {
        let shell = self.pid() as i32;
        self.foreground().is_some_and(|g| g != shell)
    }

    /// A prompt written for this pane's agent would no longer reach it: the shell would run the
    /// prose as a command, backticks included. Asked when delivering the prompt, because what the
    /// sender saw (on a phone) may be stale.
    pub fn agent_left(&self) -> bool {
        let (agent, at_prompt) = {
            let s = self.shared.lock();
            (crate::agentstatus::status(&s, self.agent, Instant::now()).is_some(), s.at_prompt)
        };
        // ConPTY has no foreground group and WSL hides its processes: trust the shell's marks.
        let foreground = cfg!(unix).then(|| self.has_foreground_process());
        !agent_reads(agent, at_prompt, foreground, || agents::detect(self.pid() as i32).is_some())
    }

    /// Processes in the foreground process group (what is running), if not the shell.
    pub fn foreground_pids(&self) -> Vec<i32> {
        let shell = self.pid() as i32;
        match self.foreground() {
            Some(g) if g != shell => agents::group(g),
            _ => Vec::new(),
        }
    }

    /// Checks which process group owns the terminal and, if it changed, whether it is an agent.
    /// Unchanged groups cost a single syscall; a non-agent program is re-probed for a few
    /// seconds in case it is a launcher (`npx`, a wrapper script…) that hasn't spawned the
    /// agent yet. Returns `true` if the detected agent changed.
    pub fn refresh_agent(&mut self) -> bool {
        let shell = self.pid() as i32;
        let pgid = self.foreground().filter(|&g| g != shell);
        let now = Instant::now();
        let agent = match (pgid, self.probe.as_mut()) {
            (None, _) => {
                self.probe = None;
                None
            },
            (Some(g), Some(p)) if p.pgid == g => {
                let settled = self.agent.is_some() || now - p.since > AGENT_RETRY_FOR;
                if settled || now - p.last < AGENT_RETRY_EVERY {
                    return false;
                }
                p.last = now;
                agents::detect(g)
            },
            (Some(g), _) => {
                self.probe = Some(Probe { pgid: g, since: now, last: now });
                agents::detect(g)
            },
        };
        let changed = agent != self.agent;
        self.agent = agent;
        changed
    }

    /// For Claude Code without a topic in its title ("Claude Code", e.g. after `/goal`) or for
    /// Antigravity, looks up its conversation topic (see `goal`). Sets `redraw` if it updates
    /// immediately, and returns a query if the summary must be read in the background.
    pub fn refresh_goal(&mut self, redraw: &mut bool) -> Option<crate::goal::AgyQuery> {
        let Some(agent) = self.agent.filter(|a| matches!(a, Agent::Claude | Agent::Antigravity)) else {
            *redraw |= self.goal.forget();
            return None;
        };
        let name = crate::agentstatus::agent_name(agent);
        let generic = self.title.as_deref().is_none_or(|t| {
            let t = t.trim();
            t.is_empty()
                || t.eq_ignore_ascii_case(&name)
                || (agent == Agent::Antigravity && t.eq_ignore_ascii_case("agy"))
        });
        if !generic || !self.goal.due() {
            return None;
        }
        let pids = self.foreground_pids();
        match agent {
            Agent::Claude => {
                *redraw |= self.goal.refresh(&pids);
                None
            },
            Agent::Antigravity => {
                let (changed, query) = self.goal.refresh_antigravity(&pids);
                *redraw |= changed;
                query
            },
            _ => None,
        }
    }

    /// Applies an Antigravity title read in the background. Returns `true` if it changed.
    pub fn apply_agent_topic(&mut self, id: &str, title: Option<String>) -> bool {
        self.agent == Some(Agent::Antigravity) && self.goal.apply_antigravity(id, title)
    }

    /// The Codex conversation this pane is running (see `codexresume`): the one it reported while
    /// it stays in the foreground or, if it does not report it, the one in its title. With `wait`,
    /// if it has to be looked up, that happens right away.
    pub fn codex_thread(&self, wait: bool) -> crate::codexresume::Thread {
        use crate::codexresume::{Query, Thread};
        let shell = self.pid() as i32;
        let pgid = self.foreground().filter(|&g| g != shell && self.agent == Some(Agent::Codex));
        let Some(pgid) = pgid else { return Thread::Unknown };
        let told = self.shared.lock().codex.clone();
        if let Some((_, id)) = told.filter(|(pid, _)| agents::group(pgid).contains(pid)) {
            return Thread::Told(id);
        }
        // With shell integration, the title only counts while the command that set it is running.
        let (integration, running, _) = self.label_meta();
        let current = !integration || running.is_some_and(|(block, _)| self.title_block == Some(block));
        let title = self.title.as_deref().filter(|_| current);
        let query = title.zip(process_cwd(pgid as u32)).and_then(|(t, cwd)| Query::new(t, &cwd));
        query.map_or(Thread::Unknown, |q| self.codex.borrow_mut().thread(pgid, q, wait))
    }

    /// The result of looking up the Codex conversation on another thread (see `Thread::Ask`).
    pub fn codex_answer(&mut self, asked: u64, thread: Option<String>) {
        self.codex.get_mut().answer(asked, thread);
    }

    /// The title set by the program, already cleaned, and the running block.
    pub fn set_title(&mut self, title: Option<String>, block: Option<u64>) {
        if self.title != title {
            self.codex.get_mut().forget();
        }
        self.title = title;
        self.title_block = block;
    }

    /// Current working directory of the shell (via PID, does not require shell integration).
    pub fn cwd(&self) -> Option<PathBuf> {
        process_cwd(self.pid())
    }

    pub fn refresh_cwd_label(&mut self) {
        if let Some(cwd) = self.cwd() {
            let home = config::home_dir();
            self.cwd_label = if cwd == home {
                "~".into()
            } else {
                cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into())
            };
            self.cwd_path = tilde_path(&cwd, &home);
        }
    }
}

/// Path with the home directory abbreviated: "~", "~/Dev", "/tmp".
pub fn tilde_path(path: &std::path::Path, home: &std::path::Path) -> String {
    let home_ok = !home.as_os_str().is_empty() && home != std::path::Path::new("/");
    match path.strip_prefix(home) {
        Ok(rest) if home_ok && rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) if home_ok => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

fn window_size(d: Dims, cell: (f32, f32)) -> WindowSize {
    WindowSize {
        num_lines: d.rows as u16,
        num_cols: d.cols as u16,
        cell_width: cell.0 as u16,
        cell_height: cell.1 as u16,
    }
}

/// Buffer passed from the PTY reader thread to the parser thread.
#[derive(Default)]
struct Inbox {
    state: std::sync::Mutex<InboxState>,
    /// Data is available (or the PTY closed).
    data: std::sync::Condvar,
    /// Buffer space is available again.
    room: std::sync::Condvar,
}

#[derive(Default)]
struct InboxState {
    bytes: Vec<u8>,
    closed: bool,
}

/// Above this pending threshold the reader blocks: backpressure slows the program down (so ⌃C
/// stops output promptly) and the terminal lock is never held longer than one chunk takes.
const INBOX_MAX: usize = 64 * 1024;

enum Taken {
    Data,
    Timeout,
    Closed,
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Moves all pending bytes into `into`, waiting (at most until `deadline`) if empty.
    fn take(&self, into: &mut Vec<u8>, deadline: Option<Instant>) -> Taken {
        let mut st = self.lock();
        while st.bytes.is_empty() {
            if st.closed {
                return Taken::Closed;
            }
            st = match deadline {
                None => self.data.wait(st).unwrap_or_else(|e| e.into_inner()),
                Some(d) => {
                    let Some(left) = d.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) else {
                        return Taken::Timeout;
                    };
                    self.data.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0
                },
            };
        }
        into.clear();
        let full = st.bytes.len() >= INBOX_MAX;
        std::mem::swap(&mut st.bytes, into);
        drop(st);
        if full {
            self.room.notify_one();
        }
        Taken::Data
    }
}

/// On macOS the PTY closes when the shell exits. On Linux it stays open as long as any other
/// process holds it: with a background server, `exit` would leave the tab open, and closing
/// it would keep its threads and scrollback in memory until the server ended. Watch the shell too.
#[cfg(target_os = "linux")]
struct ShellExit {
    /// `None` if unsupported by the kernel (Linux < 5.3): falls back to watching only the PTY.
    pidfd: Option<std::os::fd::OwnedFd>,
    /// Shell has exited: deadline for draining any remaining output.
    until: Option<Instant>,
}

#[cfg(target_os = "linux")]
impl ShellExit {
    /// Once the shell exits, its final output is already in the PTY: drain until quiet for
    /// `QUIET`, and at most `LAST` (another process may keep writing indefinitely).
    const QUIET: Duration = Duration::from_millis(100);
    const LAST: Duration = Duration::from_secs(2);

    fn watch(shell: rustix::process::Pid) -> Self {
        let pidfd = rustix::process::pidfd_open(shell, rustix::process::PidfdFlags::empty()).ok();
        ShellExit { pidfd, until: None }
    }

    /// Waits for data to read on `pty`. Returns `false` once the shell exited and no output remains.
    fn wait(&mut self, pty: &std::fs::File) -> bool {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};
        let Some(pidfd) = &self.pidfd else { return true };
        loop {
            let mut fds = [PollFd::new(pty, PollFlags::IN), PollFd::new(pidfd, PollFlags::IN)];
            let (watched, quiet) = match self.until {
                Some(until) if Instant::now() >= until => return false,
                Some(_) => (1, Some(Timespec { tv_sec: 0, tv_nsec: Self::QUIET.subsec_nanos().into() })),
                None => (2, None),
            };
            match poll(&mut fds[..watched], quiet.as_ref()) {
                Ok(0) => return false,
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return true,
                Ok(_) => {},
            }
            if !fds[1].revents().is_empty() {
                self.until = Some(Instant::now() + Self::LAST);
            }
            if !fds[0].revents().is_empty() {
                return true;
            }
        }
    }
}

/// Continuously reads from the PTY into `inbox`, marking it closed on EOF/error.
fn pty_reader(mut reader: std::fs::File, #[cfg(target_os = "linux")] mut shell: ShellExit, inbox: &Inbox) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        #[cfg(target_os = "linux")]
        if !shell.wait(&reader) {
            break;
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            },
            Err(_) => break,
        };
        let mut st = inbox.lock();
        while st.bytes.len() >= INBOX_MAX {
            st = inbox.room.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        let empty = st.bytes.is_empty();
        st.bytes.extend_from_slice(&buf[..n]);
        drop(st);
        if empty {
            inbox.data.notify_one();
        }
    }
    inbox.lock().closed = true;
    inbox.data.notify_one();
}

/// A program just enabled focus events (mode 1004) in an unfocused pane: tell it right away,
/// otherwise it assumes focus until the first switch (e.g. Claude Code in background tabs
/// restored from a saved session). Called with the lock held, matching `Pane::set_focus`.
fn report_blur(s: &Shared, was: &mut bool, reply: &PtyInput) {
    let on = s.term.mode().contains(TermMode::FOCUS_IN_OUT);
    if on && !*was && !s.focused {
        reply.reply(*b"\x1b[O");
    }
    *was = on;
}

/// Generates a fresh key for a pane's shell marks (see `Scanner::with_key`).
/// Also for its programs' reports (see `codexresume`).
fn mark_key() -> String {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // Fallback if OS randomness fails: SipHash with std's random keys.
        use std::hash::{BuildHasher, Hasher};
        let half = |i: usize| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_usize(i);
            h.finish().to_le_bytes()
        };
        b[..8].copy_from_slice(&half(0));
        b[8..].copy_from_slice(&half(1));
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[allow(clippy::too_many_arguments)]
fn reader_loop(
    id: usize,
    #[cfg(windows)] directory: windows::Directory,
    (first_block, mark_key, resume_key): (u64, String, String),
    inbox: &Inbox,
    shared: Arc<FairMutex<Shared>>,
    dirty: Arc<AtomicBool>,
    (activity, reports, meta_stamp): (Arc<AtomicU8>, Arc<AtomicBool>, Arc<AtomicU64>),
    reply: PtyInput,
    proxy: EventLoopProxy<UserEvent>,
) {
    let mut buf = Vec::new();
    let mut scratch = Vec::new();
    let mut events = Vec::new();
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    let mut scanner = Scanner::with_key(mark_key.into_bytes());
    scanner.start_at(first_block);
    let mut focus_mode = false;
    let mut marks = crate::blocks::MarkWatch::default();
    let mut codex_turn = codex::Turn::default();
    let mut codex_reports = crate::codexresume::Reports::new(resume_key);
    let mut decoder = images::Decoder::default();
    let notify = |dirty: &AtomicBool| {
        if !dirty.swap(true, Ordering::AcqRel) {
            let _ = proxy.send_event(UserEvent::Wakeup(id));
        }
    };

    loop {
        // Synchronized updates (DECSET 2026): do not wait past the timeout.
        let sync = parser.sync_timeout().sync_timeout();
        match inbox.take(&mut buf, sync.or_else(|| codex_turn.deadline())) {
            Taken::Data => {},
            // All turn bytes have arrived. Resolve it even if the PTY goes quiet.
            Taken::Timeout if sync.is_none() => buf.clear(),
            Taken::Timeout => {
                let mut s = shared.lock();
                guard::stop_sync(&mut parser, &mut s.term);
                report_blur(&s, &mut focus_mode, &reply);
                marks.output(&s.term, &s.above_hint, false, false);
                drop(s);
                notify(&dirty);
                continue;
            },
            Taken::Closed => break,
        }

        events.clear();
        // Reclaim memory after a huge copy (OSC 52).
        if scratch.capacity() > 1024 * 1024 {
            scratch = Vec::new();
        }
        let out = scanner.filtered(&buf, &mut scratch, &mut events);
        // Before advancing the parser: queries are followed by a DA1 that the emulator answers,
        // and our replies must arrive ahead of its reply (and in order).
        let mut pictures = images::Queue::default();
        for ev in &events {
            match ev {
                ScanEvent::StatusQuery => reply.reply(STATUS_REPLY),
                ScanEvent::VersionQuery => reply.reply(version_reply()),
                // Decoded without holding the lock: a large one takes a while.
                ScanEvent::KittyGraphic { data, at } => {
                    let (order, answer) = decoder.kitty(data);
                    pictures.push(*at, order);
                    if let Some(answer) = answer {
                        reply.reply(answer);
                    }
                },
                ScanEvent::Sixel { data, at } => pictures.push(*at, decoder.sixel(data)),
                _ => {},
            }
        }

        let mut notices = Vec::new();
        let was_buffered = parser.sync_timeout().sync_timeout().is_some();
        let buffered;
        {
            let mut guard = shared.lock();
            let s = &mut *guard;
            let cell = s.cell;
            if !buf.is_empty() {
                s.last_output = Some(Instant::now());
            }
            // On 133;B, advance up to that point, record cursor position, then process the rest.
            let input = events.iter().rev().find_map(|e| match e {
                ScanEvent::InputStart { id, at } => Some((*id, *at)),
                _ => None,
            });
            // The agent launched from the home screen is starting: wipe prior output (prompt and command).
            let wipe = events.iter().find_map(|e| match e {
                ScanEvent::CommandStart { id, at, .. } if s.veiled() => Some((*id, *at)),
                _ => None,
            });
            let mut input_at = None;
            let mut from = 0;
            let mut cuts = [input.map(|(_, at)| (at, false)), wipe.map(|(_, at)| (at, true))];
            // At most two split points. Avoids allocating a Vec on every PTY read.
            if matches!(cuts, [Some((a, _)), Some((b, _))] if b < a) {
                cuts.swap(0, 1);
            }
            for (at, wipe) in cuts.into_iter().flatten().filter(|(at, _)| *at <= out.len()) {
                from = pictures.write(&mut parser, (&mut s.term, &mut s.images), cell, out, from..at);
                guard::advance(&mut parser, &mut s.term, &out[from..at]);
                from = at;
                if wipe {
                    wipe_all(&mut s.term);
                } else if let Some((bid, _)) = input {
                    input_at = crate::history::input_offset(s, bid);
                }
            }
            from = pictures.write(&mut parser, (&mut s.term, &mut s.images), cell, out, from..out.len());
            guard::advance(&mut parser, &mut s.term, &out[from..]);
            buffered = parser.sync_timeout().sync_timeout().is_some();
            marks.output(&s.term, &s.above_hint, scanner.take_marked(), buffered);
            report_blur(s, &mut focus_mode, &reply);
            if !events.is_empty() || codex_turn.deadline().is_some() {
                codex_turn.update(&mut events, s.program_since.is_some(), &s.term, buffered, Instant::now());
            }
            // Everything that goes into the tab label changes here, on some scan event.
            if !events.is_empty() {
                meta_stamp.fetch_add(1, Ordering::Release);
            }
            for ev in events.drain(..) {
                match ev {
                    #[cfg(windows)]
                    ScanEvent::Directory(path) => {
                        *directory.lock().unwrap() = path;
                    },
                    ScanEvent::PromptStart(bid) => {
                        s.integration = true;
                        s.at_prompt = true;
                        s.input_at = None;
                        s.forget_program();
                        s.block_mut(bid);
                        // After clearing the screen no one shows the previous images.
                        if s.term.history_size() == 0 {
                            let Shared { term, images, .. } = &mut *s;
                            images.sweep(term);
                        }
                        while s.blocks.len() > MAX_BLOCKS {
                            s.blocks.pop_front();
                        }
                        notices.push(UserEvent::Prompt(id));
                    },
                    ScanEvent::InputStart { id: bid, .. } => {
                        if s.at_prompt && s.blocks.back().map(|b| b.id) == Some(bid) {
                            s.input_at = input_at;
                        }
                    },
                    ScanEvent::CommandStart { id: bid, command, exact, .. } => {
                        s.at_prompt = false;
                        s.input_at = None;
                        s.forget_program();
                        let bare = wipe.is_some_and(|(id, _)| id == bid);
                        if bare {
                            s.veil = None;
                        }
                        let b = s.block_mut(bid);
                        b.command = command;
                        b.exact = exact;
                        b.started = Some(Instant::now());
                        b.bare = bare;
                    },
                    ScanEvent::Private(bid) => s.block_mut(bid).private = true,
                    ScanEvent::CommandEnd { id: bid, exit } => {
                        s.forget_program();
                        let b = s.block_mut(bid);
                        if b.started.is_some() && b.finished.is_none() {
                            b.finished = Some(Instant::now());
                            b.exit = exit;
                            let secs = b.duration().map(|d| d.as_secs_f32()).unwrap_or(0.0);
                            notices.push(UserEvent::CommandDone { pane: id, exit, secs });
                        }
                    },
                    ScanEvent::StatusQuery | ScanEvent::VersionQuery => {},
                    ScanEvent::Status { task, state, info } => {
                        let was_blocked = s.blocked();
                        let prev_msg = s.program_msg.clone();
                        let prev_kind = s.program_kind.clone();
                        if info.app.is_some() {
                            s.program_app = info.app;
                        }
                        if task.is_empty() {
                            s.program_msg = info.msg;
                        }
                        if state == ProgramState::Blocked {
                            s.program_kind = info.kind;
                            if !was_blocked {
                                s.program_changed = Some(Instant::now());
                            }
                        }
                        let finished = s.set_status(task, state);
                        if !s.blocked() {
                            s.program_kind = None;
                        }
                        let prompt_changed = s.blocked() && (s.program_msg != prev_msg || s.program_kind != prev_kind);
                        if (!was_blocked && s.blocked()) || prompt_changed {
                            notices.push(UserEvent::AgentWaiting(id));
                        }
                        if let Some((ok, secs)) = finished {
                            let exit = Some(if ok { 0 } else { 1 });
                            notices.push(UserEvent::CommandDone { pane: id, exit, secs });
                            notices.push(UserEvent::AgentDone { pane: id, ok, secs });
                        }
                    },
                    ScanEvent::StatusClear(None) => s.forget_program(),
                    ScanEvent::StatusClear(Some(task)) => {
                        s.program.retain(|(t, _)| *t != task);
                        if !s.blocked() {
                            s.program_kind = None;
                        }
                    },
                    ScanEvent::Progress(on) => s.progress = on,
                    ScanEvent::Resume(body) => {
                        codex_reports.read(&body, crate::restore::now_secs() as i64);
                        s.codex = codex_reports.thread().cloned();
                    },
                    // Already placed along with the text.
                    ScanEvent::KittyGraphic { .. } | ScanEvent::Sixel { .. } => {},
                }
            }
            if !buffered && s.program_app.as_deref() == Some("codex") && s.program_kind.as_deref() == Some("question") {
                if let Some(question) = codex::dialog(&s.term) {
                    s.program_msg = Some(question);
                }
            }
            latest(&mut notices);
            reports.store(!s.program.is_empty(), Ordering::Release);
            let now = s.activity() as u8;
            if activity.swap(now, Ordering::AcqRel) != now {
                notices.push(UserEvent::Activity);
            }
            if s.at_prompt && s.integration {
                trim_top_blank_rows(&mut s.term);
            }
            // As soon as anything moves the cursor (the prompt, or `.zshrc` output), stop reserving
            // space and draw at the actual cursor position.
            if s.reserve_prompt {
                let t = &s.term;
                let untouched = t.grid().cursor.point == Default::default()
                    && t.history_size() == 0
                    && !t.mode().contains(TermMode::ALT_SCREEN);
                s.reserve_prompt = untouched;
            }
        }
        for n in notices {
            let _ = proxy.send_event(n);
        }
        // Inside DECSET 2026 the screen does not change until `?2026l`: avoid spurious wakeups.
        if !(was_buffered && buffered) {
            notify(&dirty);
        }
    }
    let _ = proxy.send_event(UserEvent::Exited(id));
}

/// Keeps only the last notice of each kind: thousands of turns in a single PTY read cannot
/// come from real interaction, and the main thread would have to handle them one by one.
fn latest(notices: &mut Vec<UserEvent>) {
    let kinds: Vec<_> = notices.iter().map(std::mem::discriminant).collect();
    let mut i = 0;
    notices.retain(|_| {
        i += 1;
        !kinds[i..].contains(&kinds[i - 1])
    });
}

/// Clears the entire terminal (screen and scrollback) and moves the cursor to the top (like `clear`).
fn wipe_all<T: EventListener>(term: &mut Term<T>) {
    use alacritty_terminal::vte::ansi::{ClearMode, Handler};
    term.selection = None;
    // On the primary screen, cleared lines move into scrollback, so clear history afterwards.
    term.clear_screen(ClearMode::All);
    term.grid_mut().clear_history();
    term.goto(0, 0);
}

/// On a freshly opened or cleared screen, pulls the prompt up to the first row.
///
/// Many prompts start with blank lines (starship's `add_newline`, or a filler line that
/// only has content inside a repo). At the very top they leave an awkward gap under the
/// tabs, so blank rows above the cursor are removed. Only runs when scrollback is empty:
/// between commands the prompt stays as the shell drew it. Content and cursor move up
/// together, so zle's relative cursor motions (prompt redraw, RPROMPT) still line up.
pub(crate) fn trim_top_blank_rows<T: EventListener>(term: &mut Term<T>) {
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::cell::Flags;
    use alacritty_terminal::term::TermMode;
    use alacritty_terminal::vte::ansi::{Color, Handler, NamedColor};

    if term.mode().contains(TermMode::ALT_SCREEN) || term.history_size() != 0 {
        return;
    }
    let cursor = term.grid().cursor.point;
    if cursor.line.0 <= 0 {
        return;
    }
    let visible = Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT;
    let cols = term.columns();
    let blank = |line: i32| {
        let row = &term.grid()[Line(line)];
        (0..cols).all(|c| {
            let cell = &row[Column(c)];
            cell.c == ' '
                && cell.bg == Color::Named(NamedColor::Background)
                && !cell.flags.intersects(visible)
                && images::cell_of(cell).is_none()
                // Cells carrying the prompt mark have `extra`: empty slice, not `None`.
                && cell.zerowidth().is_none_or(|z| z.is_empty())
        })
    };
    let n = (0..cursor.line.0).take_while(|&l| blank(l)).count();
    if n == 0 {
        return;
    }
    // delete_lines deletes from the cursor row: move to row 0, delete, then restore
    // position minus `n` (without `goto`, which would clear pending line wrap).
    term.grid_mut().cursor.point.line = Line(0);
    term.delete_lines(n);
    // Deleting from row 0 scrolls lines into history, which was empty (checked above).
    term.grid_mut().clear_history();
    term.grid_mut().cursor.point.line = Line(cursor.line.0 - n as i32);
}

#[cfg(unix)]
pub fn default_shell() -> String {
    if let Ok(s) = std::env::var("SHELL") {
        if !s.is_empty() {
            return s;
        }
    }
    if let Some(s) = ffi::proc::login_shell() {
        return s;
    }
    if cfg!(target_os = "macos") {
        "/bin/zsh".into()
    } else {
        "/bin/sh".into()
    }
}

/// When launched from Finder, LANG is unset: infer it from the system locale.
fn default_lang() -> &'static str {
    static LANG: OnceLock<String> = OnceLock::new();
    LANG.get_or_init(|| {
        if let Some(s) = crate::os::locale() {
            let loc = s.trim().split('@').next().unwrap_or("");
            let ok = loc.len() == 5
                && loc.as_bytes()[2] == b'_'
                && loc[..2].chars().all(|c| c.is_ascii_lowercase())
                && loc[3..].chars().all(|c| c.is_ascii_uppercase());
            if ok {
                return format!("{loc}.UTF-8");
            }
        }
        "en_US.UTF-8".to_string()
    })
}

/// Shell integration files stored in the data directory.
#[derive(Clone)]
struct ShellFiles {
    /// The `ZDOTDIR` containing `.zshenv` loaded by `zsh`.
    #[cfg(unix)]
    zdotdir: PathBuf,
    #[cfg(unix)]
    zsh: PathBuf,
    bash: PathBuf,
    #[cfg(unix)]
    fish: PathBuf,
}

/// Writes (once per launch) the zsh, bash, and fish shell integration files.
fn shell_integration_files() -> Option<ShellFiles> {
    static FILES: OnceLock<Option<ShellFiles>> = OnceLock::new();
    FILES
        .get_or_init(|| {
            let dir = config::data_dir().join("shell");
            #[cfg(unix)]
            let zdotdir = dir.join("zsh");
            #[cfg(unix)]
            std::fs::create_dir_all(&zdotdir).ok()?;
            #[cfg(windows)]
            std::fs::create_dir_all(&dir).ok()?;
            let write = |p: PathBuf, content: &str| -> Option<PathBuf> {
                if std::fs::read_to_string(&p).ok().as_deref() != Some(content) {
                    std::fs::write(&p, content).ok()?;
                }
                Some(p)
            };
            #[cfg(unix)]
            write(zdotdir.join(".zshenv"), ZSHENV)?;
            #[cfg(unix)]
            let zsh = write(dir.join("midterm.zsh"), ZSH_INTEGRATION)?;
            let bash = write(dir.join("midterm.bash"), BASH_INTEGRATION)?;
            #[cfg(unix)]
            let fish = write(dir.join("midterm.fish"), FISH_INTEGRATION)?;
            Some(ShellFiles {
                #[cfg(unix)]
                zdotdir,
                #[cfg(unix)]
                zsh,
                bash,
                #[cfg(unix)]
                fish,
            })
        })
        .clone()
}

/// Is this bash 4.4 or newer? Older versions (macOS's 3.2) read login files before `ENV` under
/// `--posix -l` and remain in POSIX mode, so launch them without integration. Probed once
/// per path.
#[cfg(unix)]
fn bash_is_modern(path: &str) -> bool {
    /// Probed when opening the pane, on the window thread.
    const WAIT: Duration = Duration::from_secs(1);
    static SEEN: OnceLock<std::sync::Mutex<HashMap<String, bool>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(&ok) = seen.lock().unwrap().get(path) {
        return ok;
    }
    let start = Instant::now();
    let mut cmd = std::process::Command::new(path);
    cmd.args(["--norc", "--noprofile", "-c", "echo ${BASH_VERSINFO[0]} ${BASH_VERSINFO[1]}"]);
    let ok = platform::output_within(&mut cmd, WAIT).is_some_and(|o| {
        let v: Vec<u32> = String::from_utf8_lossy(&o).split_whitespace().filter_map(|n| n.parse().ok()).collect();
        matches!(v[..], [major, minor] if (major, minor) >= (4, 4))
    });
    // If it timed out, probe again when the next pane opens.
    if ok || start.elapsed() < WAIT {
        seen.lock().unwrap().insert(path.to_string(), ok);
    }
    ok
}

/// Arguments and env for bash to load shell integration: `--posix` makes it read only `ENV`
/// (the script), which leaves POSIX mode and loads user config like a login shell (see
/// `midterm.bash`). `run` is the command resumed when restoring a session.
fn bash_integration(script: &Path, run: Option<&str>, env: &mut HashMap<String, String>) -> Vec<String> {
    if let Some(orig) = std::env::var_os("ENV") {
        env.insert("MIDTERM_ORIG_ENV".into(), orig.to_string_lossy().into_owned());
    }
    env.insert("ENV".into(), script.to_string_lossy().into_owned());
    env.insert("MIDTERM_BASH_INJECT".into(), "1".into());
    // In POSIX mode the default history file would be ~/.sh_history.
    if std::env::var_os("HISTFILE").is_none() {
        env.insert("HISTFILE".into(), config::home_dir().join(".bash_history").to_string_lossy().into_owned());
        env.insert("MIDTERM_BASH_UNEXPORT_HISTFILE".into(), "1".into());
    }
    if let Some(cmd) = run {
        env.insert("MIDTERM_RUN".into(), cmd.into());
    }
    vec!["--posix".into(), "-l".into()]
}

#[cfg(target_os = "macos")]
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    ffi::proc::cwd(pid as i32)
}

/// Tab title stripped of leading agent symbols, which also animate while working:
/// "✳ Fix tests", "⠐ Fix tests", "◇  Ready".
pub fn clean_title(t: &str) -> String {
    // Codex alternates these two prefixes while asking. The waiting dot already indicates it.
    let t =
        t.strip_prefix("[ ! ] Action Required | ").or_else(|| t.strip_prefix("[ . ] Action Required | ")).unwrap_or(t);
    t.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || (!c.is_ascii() && !c.is_alphanumeric()))
        .trim_end()
        .to_string()
}

#[cfg(target_os = "linux")]
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line, Point};
    use std::sync::mpsc;

    /// A background server keeps the PTY open: the pane still closes when the shell exits,
    /// after draining everything the shell wrote.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_left_behind_does_not_keep_the_pane_open() {
        let script = "trap '' HUP; sleep 20 & seq 20000; echo fin; exit";
        let options = tty::Options {
            shell: Some(tty::Shell::new("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let pty = tty::new(&options, window_size(Dims { cols: 80, rows: 24 }, (8.0, 16.0)), 0).unwrap();
        let flags = rustix::fs::fcntl_getfl(pty.file()).unwrap();
        rustix::fs::fcntl_setfl(pty.file(), flags - rustix::fs::OFlags::NONBLOCK).unwrap();
        let (inbox, mut all, mut part) = (Arc::new(Inbox::default()), Vec::new(), Vec::new());
        let (reader, feeder) = (pty.file().try_clone().unwrap(), inbox.clone());
        let shell = ShellExit::watch(rustix::process::Pid::from_child(pty.child()));
        let start = Instant::now();
        std::thread::spawn(move || pty_reader(reader, shell, &feeder));
        while let Taken::Data = inbox.take(&mut part, None) {
            all.append(&mut part);
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        assert!(
            all.ends_with(b"20000\r\nfin\r\n"),
            "{}",
            String::from_utf8_lossy(&all[all.len().saturating_sub(40)..])
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_bash_that_does_not_answer_is_asked_again_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bash");
        // Written by another process so no other test inherits the open write fd.
        let script = |body: &str| {
            let mut sh = std::process::Command::new("sh");
            sh.args(["-c", "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$0\" && chmod +x \"$0\""]).arg(&path).arg(body);
            assert!(sh.status().unwrap().success());
        };
        let path = path.to_str().unwrap();
        script("exec sleep 30");
        let start = Instant::now();
        assert!(!bash_is_modern(path));
        assert!(start.elapsed() < Duration::from_secs(10));
        script("echo 5 2");
        assert!(bash_is_modern(path));
        // Already answered: should not be probed again.
        script("echo 3 2");
        assert!(bash_is_modern(path));
    }

    #[test]
    fn bash_loads_the_integration_through_env_in_posix_mode() {
        let mut env = HashMap::new();
        let args = bash_integration(Path::new("/x/midterm.bash"), Some("claude --resume 1"), &mut env);
        assert_eq!(args, ["--posix", "-l"]);
        assert_eq!(env.get("ENV").map(String::as_str), Some("/x/midterm.bash"));
        assert_eq!(env.get("MIDTERM_BASH_INJECT").map(String::as_str), Some("1"));
        assert_eq!(env.get("MIDTERM_RUN").map(String::as_str), Some("claude --resume 1"));
        // Without a user HISTFILE, use bash's default (in POSIX mode it would be ~/.sh_history).
        if std::env::var_os("HISTFILE").is_none() {
            assert!(env.get("HISTFILE").is_some_and(|h| Path::new(h).ends_with(".bash_history")));
            assert!(env.contains_key("MIDTERM_BASH_UNEXPORT_HISTFILE"));
        }
        assert!(BASH_INTEGRATION.contains("MIDTERM_BASH_INJECT") && BASH_INTEGRATION.contains("MIDTERM_RUN"));
        // macOS ships bash 3.2: runs without integration.
        #[cfg(unix)]
        if std::path::Path::new("/bin/bash").exists() && cfg!(target_os = "macos") {
            assert!(!bash_is_modern("/bin/bash"));
        }
        #[cfg(unix)]
        assert!(!bash_is_modern("/no/existe/bash"));
    }

    /// The zsh and bash integrations (using the real shell if installed) and the scanner agree:
    /// the command arrives exactly as typed, including newlines.
    #[cfg(unix)]
    #[test]
    fn shells_send_the_command_exactly_as_typed() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            "rm -rf build\ncp -r src out",
            "printf '100%% %s\\n' \"ñ 🦀\" \\\n\t| cat; echo %0A",
            "echo \x01\x1b[31m\x7f",
        ];
        let mut tested = 0;
        for (shell, file, source) in
            [("zsh", "midterm.zsh", ZSH_INTEGRATION), ("bash", "midterm.bash", BASH_INTEGRATION)]
        {
            let installed = std::process::Command::new(shell).arg("--version").output().is_ok();
            if !installed || (shell == "bash" && !bash_is_modern(shell)) {
                continue;
            }
            tested += 1;
            let script = dir.path().join(file);
            std::fs::write(&script, source).unwrap();
            for cmd in cases {
                // bash pulls the command from history; zsh receives it directly.
                let run = "source \"$1\"; [[ -n $BASH_VERSION ]] && { builtin history -s -- \"$2\"; _midterm_hc=$HISTCMD; }; \
                           _midterm_preexec \"$2\"";
                let out = std::process::Command::new(shell)
                    .args([if shell == "zsh" { "-f" } else { "--norc" }, "-i", "-c", run, shell])
                    .arg(&script)
                    .arg(cmd)
                    .env("MIDTERM_KEY", "c0ffee")
                    .env_remove("MIDTERM_PROMPT")
                    .stdin(std::process::Stdio::null())
                    .output()
                    .unwrap();
                let (mut events, mut rest) = (Vec::new(), Vec::new());
                Scanner::with_key(b"c0ffee".to_vec()).feed(&out.stdout, &mut rest, &mut events);
                let got = events.into_iter().find_map(|e| match e {
                    ScanEvent::CommandStart { command, exact, .. } => Some((command, exact)),
                    _ => None,
                });
                let err = String::from_utf8_lossy(&out.stderr);
                assert_eq!(got, Some((Some(cmd.to_string()), true)), "{shell}: {:?}\n{err}", out.stdout);
            }
        }
        assert!(tested > 0 || cfg!(not(target_os = "macos")), "macOS trae zsh");
    }

    /// Entering a directory whose `package.json` never ends (a FIFO) does not hang the prompt.
    #[test]
    #[cfg(unix)]
    fn a_folder_cannot_hang_the_zsh_prompt() {
        use std::process::{Command, Stdio};
        if Command::new("zsh").arg("--version").output().is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (script, pipe, ts) = (dir.path().join("midterm.zsh"), dir.path().join("pipe"), dir.path().join("ts [x]"));
        std::fs::write(&script, ZSH_INTEGRATION).unwrap();
        std::fs::create_dir(&pipe).unwrap();
        std::fs::create_dir(&ts).unwrap();
        assert!(Command::new("mkfifo").arg(pipe.join("package.json")).status().unwrap().success());
        std::fs::write(ts.join("package.json"), "{\"devDependencies\": {\"typescript\": \"6\"}}").unwrap();
        for (folder, tech) in [(&pipe, "js"), (&ts, "ts")] {
            let mut zsh = Command::new("zsh")
                .args(["-f", "-i", "-c", "source \"$1\"; tech=; _midterm_tech; print -rn -- \"$tech\"", "zsh"])
                .arg(&script)
                .current_dir(folder)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let start = Instant::now();
            while zsh.try_wait().unwrap().is_none() {
                if start.elapsed() > Duration::from_secs(10) {
                    zsh.kill().unwrap();
                    zsh.wait().unwrap();
                    panic!("zsh se ha quedado esperando en {}", folder.display());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let out = zsh.wait_with_output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), tech, "{}", folder.display());
        }
    }

    #[test]
    fn prompts_never_reach_an_agent_that_is_asking_for_permission() {
        let asking = Arc::new(AtomicBool::new(true));
        let blocked = {
            let asking = asking.clone();
            move || asking.load(Ordering::SeqCst)
        };
        let (tx, rx) = mpsc::channel();
        let to = |tx: &mpsc::Sender<Vec<u8>>| {
            let tx = tx.clone();
            move |bytes| tx.send(bytes).is_ok()
        };
        let later = PASTE_SETTLE * 4;
        // While a permission prompt is on screen, nothing is written, neither pasted nor typed.
        for bracketed in [true, false] {
            assert!(!deliver_prompt("No, don't run that", bracketed, to(&tx), blocked.clone()));
        }
        assert!(rx.recv_timeout(later).is_err());
        // The prompt appears between the text and Enter: Enter must not answer it.
        asking.store(false, Ordering::SeqCst);
        assert!(deliver_prompt("hola", true, to(&tx), blocked.clone()));
        asking.store(true, Ordering::SeqCst);
        assert_eq!(rx.recv().unwrap(), b"\x1b[200~hola\x1b[201~");
        assert!(rx.recv_timeout(later).is_err());
        // With nothing waiting, both the message and its Enter are sent, stripped of control chars.
        asking.store(false, Ordering::SeqCst);
        assert!(deliver_prompt("a\x1b[201~\x03b\n", true, to(&tx), blocked.clone()));
        assert_eq!(rx.recv().unwrap(), b"\x1b[200~a[201~b\n\x1b[201~");
        assert_eq!(rx.recv_timeout(later * 10).unwrap(), b"\r");
        assert!(deliver_prompt("ls", false, to(&tx), blocked));
        assert_eq!(rx.recv().unwrap(), b"ls\r");
    }

    #[test]
    fn a_prompt_for_an_agent_that_left_does_not_reach_the_shell() {
        let (yes, no) = (|| true, || false);
        // Running, with and without foreground groups (Windows), and after `exec claude`.
        assert!(agent_reads(true, false, Some(true), no));
        assert!(agent_reads(true, false, None, no));
        assert!(agent_reads(true, false, Some(false), yes));
        // It exited, but its last report is still there: the shell owns the terminal again.
        assert!(!agent_reads(true, false, Some(false), no));
        assert!(!agent_reads(true, true, None, no));
        // Another program took its place.
        assert!(!agent_reads(false, false, Some(true), no));
        assert!(!agent_reads(false, false, None, yes));
    }

    #[test]
    fn clipboard_queries_reach_the_permission_prompt_only_for_live_output() {
        struct Capture(mpsc::Sender<Event>);
        impl EventListener for Capture {
            fn send_event(&self, event: Event) {
                if matches!(event, Event::ClipboardLoad(..) | Event::ClipboardStore(..) | Event::PtyWrite(..)) {
                    self.0.send(event).unwrap();
                }
            }
        }

        for screen in [b"".as_slice(), b"old\x1b]52;c;b2xk\x07\x1b]52;c;?\x07"] {
            let (tx, rx) = mpsc::channel();
            let config = term_config(100, CursorShape::Block, false);
            let dims = Dims { cols: 40, rows: 4 };
            let mut term = pane_term(config, &dims, Capture(tx), screen);
            assert!(rx.try_recv().is_err());
            let mut parser: Processor<StdSyncHandler> = Processor::new();
            parser.advance(&mut term, b"\x1b]52;c;?\x07");
            assert!(matches!(rx.try_recv(), Ok(Event::ClipboardLoad(..))));
            assert!(rx.try_recv().is_err());
        }
    }

    fn term(cols: usize, rows: usize) -> Term<VoidListener> {
        Term::new(term_config(100, CursorShape::Block, false), &Dims { cols, rows }, VoidListener)
    }

    fn feed(t: &mut Term<VoidListener>, bytes: &[u8]) {
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(t, bytes);
    }

    fn row(t: &Term<VoidListener>, line: i32) -> String {
        let r = &t.grid()[Line(line)];
        (0..t.columns()).map(|c| r[Column(c)].c).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn one_notice_of_each_kind_per_read() {
        let mut n = Vec::new();
        for i in 0..1000 {
            n.push(UserEvent::AgentWaiting(1));
            n.push(UserEvent::AgentDone { pane: 1, ok: i == 999, secs: 0.0 });
        }
        n.push(UserEvent::Prompt(1));
        latest(&mut n);
        use UserEvent::{AgentDone, AgentWaiting, Prompt};
        assert!(matches!(n.as_slice(), [AgentWaiting(1), AgentDone { ok: true, .. }, Prompt(1)]));
    }

    #[test]
    fn paths_abbreviate_the_home() {
        let home = std::path::Path::new("/Users/midu");
        let t = |p: &str| tilde_path(std::path::Path::new(p), home);
        assert_eq!(t("/Users/midu"), "~");
        assert_eq!(t("/Users/midu/Dev"), "~/Dev");
        assert_eq!(t("/Users/midu/Dev/midterm"), "~/Dev/midterm");
        assert_eq!(t("/Users/midudev"), "/Users/midudev");
        assert_eq!(t("/tmp"), "/tmp");
        assert_eq!(t("/"), "/");
        assert_eq!(tilde_path(std::path::Path::new("/tmp"), std::path::Path::new("/")), "/tmp");
    }

    #[test]
    fn titles_lose_the_agent_spinner() {
        assert_eq!(clean_title("✳ Fix tab titles"), "Fix tab titles");
        assert_eq!(clean_title("⠐ Fix tab titles"), "Fix tab titles");
        assert_eq!(clean_title("[ ! ] Action Required | Fix tabs | midterm"), "Fix tabs | midterm");
        assert_eq!(clean_title("[ . ] Action Required | Fix tabs | midterm"), "Fix tabs | midterm");
        assert_eq!(clean_title("◇  Ready (midterm) "), "Ready (midterm)");
        assert_eq!(clean_title("~/Dev/midterm"), "~/Dev/midterm");
        assert_eq!(clean_title("Año nuevo"), "Año nuevo");
        assert_eq!(clean_title("✳ "), "");
    }

    #[test]
    fn activity_from_program_status_progress_and_commands() {
        use ProgramState::*;
        let st = |list: &[(&str, ProgramState)]| list.iter().map(|(t, s)| (t.to_string(), *s)).collect::<Vec<_>>();
        // Without program state: running command (unless alt screen), or a progress bar.
        assert_eq!(activity_of(&[], false, false, false), Activity::Idle);
        assert_eq!(activity_of(&[], false, true, false), Activity::Busy);
        assert_eq!(activity_of(&[], false, true, true), Activity::Idle);
        assert_eq!(activity_of(&[], true, false, false), Activity::Busy);
        // Idle Claude Code is still a running command, but its reported state takes precedence.
        assert_eq!(activity_of(&st(&[("", Idle)]), false, true, false), Activity::Idle);
        assert_eq!(activity_of(&st(&[("", Done)]), true, true, false), Activity::Idle);
        assert_eq!(activity_of(&st(&[("", Working)]), false, true, false), Activity::Busy);
        // A working background subtask counts; one waiting for the user has higher priority.
        assert_eq!(activity_of(&st(&[("", Idle), ("a1", Working)]), false, true, false), Activity::Busy);
        assert_eq!(activity_of(&st(&[("", Working), ("a1", Blocked)]), false, true, false), Activity::Waiting);
        assert!(Activity::Waiting > Activity::Busy && Activity::Busy > Activity::Idle);
    }

    #[test]
    fn prompt_with_leading_blank_lines_goes_to_the_top() {
        // Like starship with add_newline and an empty filler line.
        let mut t = term(20, 6);
        // The PTY converts every \n into \r\n.
        feed(&mut t, b"\r\n\x1b[1m                   \x1b[0m\r\n\x1b[33m\xe2\x97\x8e\x1b[0m ");
        trim_top_blank_rows(&mut t);
        assert_eq!(row(&t, 0), "◎");
        assert_eq!(t.grid().cursor.point, Point::new(Line(0), Column(2)));
        assert_eq!(t.history_size(), 0);
        // Subsequent input stays in place.
        feed(&mut t, b"ls");
        assert_eq!(row(&t, 0), "◎ ls");
    }

    #[test]
    fn keeps_content_and_history() {
        let mut t = term(20, 4);
        feed(&mut t, b"hola\r\n\r\n$ ");
        trim_top_blank_rows(&mut t);
        assert_eq!(row(&t, 0), "hola");
        assert_eq!(t.grid().cursor.point.line, Line(2));

        // With scrollback present, nothing is touched even if the visible top rows are blank.
        let mut t = term(20, 3);
        feed(&mut t, b"a\r\nb\r\nc\r\n\r\n\r\n$ ");
        assert!(t.history_size() > 0);
        let before = t.grid().cursor.point;
        trim_top_blank_rows(&mut t);
        assert_eq!(t.grid().cursor.point, before);
    }
}
