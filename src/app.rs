//! Window, events, and application state.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use alacritty_terminal::event::{Event as TermEvent, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{ClipboardType, TermMode};
use alacritty_terminal::vte::ansi::{ClearMode, CursorShape, Handler};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Fullscreen, UserAttentionType, Window, WindowId};

use crate::blink;
use crate::blocks::{self, LinkHit};
use crate::clipboard::{self, Clipboard};
use crate::config::{self, Config, Theme};
use crate::confirm::{ConfirmDialog, PendingAction};
use crate::draw::{self, Ctx, PaneDraw, Search, SearchButton, TabBar};
use crate::font::Fonts;
use crate::history::{self, HistoryMenu};
use crate::i18n::{self, S};
use crate::input::{self, KeyMods};
use crate::layout::{self, Dir, Divider, Node, Rect, Root};
use crate::palette::{Action, Item, Palette};
use crate::pane::{self, Activity, Dims, Pane, SpawnOptions, UserEvent};
use crate::prefs::{self, Prefs};
use crate::renderer::{Frame, Renderer};
use crate::themes;

mod archiveglue;
mod branchglue;
mod diffglue;
mod floatglue;
mod homeglue;
mod maxglue;
mod mcpglue;
mod menuglue;
mod motion;
mod native;
mod newsglue;
mod procglue;
mod remoteglue;
mod reopenglue;
mod sessionglue;
mod sideglue;
mod smartglue;
mod spaceglue;
mod statsglue;
mod treeglue;
mod updateglue;
mod urlglue;
mod voiceglue;
mod webglue;
mod windows;

pub use windows::background;

struct Gfx {
    /// Shared with the renderer on Linux (softbuffer needs it while alive).
    window: std::sync::Arc<Window>,
    renderer: Renderer,
    last_frame: Instant,
    animation_due: Option<Instant>,
    fonts: Fonts,
    scale: f32,
}

impl Gfx {
    fn request_redraw(&self) {
        #[cfg(any(windows, target_os = "linux"))]
        self.renderer.expect_redraw();
        self.window.request_redraw();
    }
}

struct Tab {
    /// Its panes: the tree and floating panes (see `layout::Root`).
    root: Root,
    focused: usize,
    activity: Option<bool>,
    /// Maximized pane (⇧⌘↩): fills the tab while the others collapse into strips on its sides
    /// (`Node::layout_maximized`). The tree is unchanged, so restoring returns it as it was.
    maximized: Option<usize>,
    /// Identity for animating the tab bar (`tabmotion`): stays constant as tabs open or close.
    uid: u64,
    /// Optional user-assigned space name (overrides automatic folder summary).
    custom_name: Option<String>,
    /// Broadcast keyboard/paste input to every terminal pane in this space.
    broadcast: bool,
}

impl Tab {
    fn new(root: Root, focused: usize, maximized: Option<usize>) -> Tab {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let uid = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Tab { root, focused, activity: None, maximized, uid, custom_name: None, broadcast: false }
    }
}

struct Mouse {
    pos: (f32, f32),
    left_down: bool,
    press_pos: (f32, f32),
    selecting: Option<usize>,
    moved: bool,
    click_count: u8,
    last_click: Option<(Instant, usize, i32, usize)>,
    last_bar_click: Option<Instant>,
    last_tab_click: Option<(Instant, usize)>,
    reporting: Option<(usize, u8)>,
    last_report: Option<(i32, usize)>,
    icon: CursorIcon,
    /// Divider currently being dragged: (index, mouse offset from the start of the line).
    divider: Option<(usize, f32)>,
    last_divider_click: Option<(Instant, usize)>,
    last_card_click: Option<(Instant, usize)>,
    /// Output path pressed on: opens on release without dragging.
    path_click: Option<(PathBuf, Option<usize>)>,
    /// Output URL pressed on: opens in the system browser on release without dragging.
    url_click: Option<String>,
    /// Folded pane (vertical strip) under the mouse.
    folded: Option<usize>,
    /// The mouse has left the window (`pos` is where it was).
    outside: bool,
}

impl Default for Mouse {
    fn default() -> Self {
        Mouse {
            pos: (0.0, 0.0),
            outside: false,
            left_down: false,
            press_pos: (0.0, 0.0),
            selecting: None,
            moved: false,
            click_count: 0,
            last_click: None,
            last_bar_click: None,
            last_tab_click: None,
            reporting: None,
            last_report: None,
            icon: CursorIcon::Default,
            divider: None,
            last_divider_click: None,
            last_card_click: None,
            path_click: None,
            url_click: None,
            folded: None,
        }
    }
}

#[derive(Default)]
struct Layout {
    content: Rect,
    sizes: layout::Sizes,
    panes: Vec<(usize, Rect)>,
    /// Panes from `panes` folded into a vertical strip.
    folded: Vec<usize>,
    dividers: Vec<Divider>,
    bar: Option<TabBar>,
    /// Free-floating panes in the tab, bottom to top (their contents are also in `panes`).
    floats: Vec<floatglue::FloatGeom>,
    /// Auto-fitted floating cards on the canvas (default floating mode).
    cards: Vec<floatglue::FloatGeom>,
}

impl Layout {
    /// Where pane `id` is located, if visible in this tab.
    fn rect_of(&self, id: usize) -> Option<Rect> {
        self.panes.iter().find(|(p, _)| *p == id).map(|(_, r)| *r)
    }
}

/// Minimum pane size when resizing (columns, rows). Any narrower column is unreadable
/// and folds into a vertical strip.
const MIN_PANE: (f32, f32) = (12.0, 3.0);
/// How often a header title repaints while scrolling.
const MARQUEE_FRAME: Duration = Duration::from_millis(16);

/// A button that highlights under the mouse (`App::hovers`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum HoverKey {
    /// Top-right buttons: agents, ports, processes, and stats.
    Bar(u8),
    /// One in a pane header.
    Card(usize, floatglue::FloatHit),
    /// One in the `agent-browser` viewer.
    Pip(crate::webpip::Hit),
}
/// Duration of the bottom toast notification (see `toast_time`), plus fade-in and fade-out times.
const TOAST_FOR: Duration = Duration::from_millis(1800);
const TOAST_MAX: Duration = Duration::from_secs(10);
const TOAST_IN: Duration = Duration::from_millis(180);
const TOAST_OUT: Duration = Duration::from_millis(240);

/// The blinking caret: if it changes or moves, the blink cycle restarts visible.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Caret {
    /// Terminal pane cursor at this cell.
    Pane(usize, Point),
    /// Sidebar search caret, after this many bytes of the query.
    Sidebar(usize),
    /// Home screen prompt caret: byte offset and total text length.
    Home(usize, usize, usize),
}

pub struct App {
    cfg: Config,
    theme: Theme,
    cfg_mtime: Option<SystemTime>,
    startup_error: Option<String>,
    /// When starting with an unreadable TOML config, do not overwrite the skipped session.
    preserve_saved_session: bool,
    proxy: EventLoopProxy<UserEvent>,
    gfx: Option<Gfx>,
    panes: HashMap<usize, Pane>,
    #[cfg(target_os = "macos")]
    dock_waiting: usize,
    tabs: Vec<Tab>,
    active: usize,
    next_id: usize,
    mods: ModifiersState,
    #[cfg(any(windows, target_os = "linux"))]
    ctrl_shift: bool,
    lalt: bool,
    ralt: bool,
    mouse: Mouse,
    focused: bool,
    search: Option<Search>,
    palette: Option<Palette>,
    palette_scroll: usize,
    /// Palette row under the mouse (screen position, not result index).
    palette_hover: Option<usize>,
    /// History menu (↑ at the prompt), its last drawn layout, and hovered row.
    history: Option<HistoryMenu>,
    history_drawn: Option<history::Drawn>,
    history_hover: Option<usize>,
    history_wheel: f64,
    /// Branch menu, opened from the prompt branch chip (`app/branchglue.rs`).
    branches: Option<crate::branches::BranchMenu>,
    /// Chip anchoring the branch menu: stays highlighted while it is open.
    branch_chip: Option<alacritty_terminal::term::cell::Hyperlink>,
    prefs: Option<Prefs>,
    prefs_wheel: f64,
    /// Agent usage page (⇧⌘U, see `statsglue`) for this window.
    stats: Option<crate::stats::StatsView>,
    /// Mobile remote control (`app/remoteglue.rs`).
    remote: remoteglue::RemoteState,
    /// Midterm updates (`app/updateglue.rs`).
    update: updateglue::UpdateState,
    /// Latest usage snapshot (shared across windows with a revision number) and in-flight scan.
    stats_data: Option<(u64, std::sync::Arc<crate::stats::Data>)>,
    stats_progress: Option<std::sync::Arc<crate::stats::Progress>>,
    /// 7-day usage by directory and agent (used to sort terminals in the sidebar).
    sidebar_usage: crate::stats::WeekUsage,
    sidebar_usage_due: Option<Instant>,
    sidebar_usage_loading: bool,
    /// Projects where an agent was used during this session (directory -> latest timestamp).
    live_agent_projects: HashMap<PathBuf, u64>,
    preedit: Option<String>,
    hovered_block: Option<(usize, u64)>,
    hovered_link: Option<(usize, LinkHit)>,
    hovered_divider: Option<usize>,
    /// Clickable prompt chip (branch or changes) under the mouse, per pane.
    hovered_chip: Option<(usize, alacritty_terminal::term::cell::Hyperlink)>,
    /// Output URL (or its button) under the mouse (see `urls`).
    url_hover: Option<crate::urls::Hover>,
    /// Bottom toast notification: text, fade-in start time, and expiry time.
    toast: Option<(String, Instant, Instant)>,
    /// Stream mode: recently pressed keys (see `keycast`).
    keycast: crate::keycast::Keycast,
    keycast_drawn: Option<u64>,
    zoom: f32,
    initial_cwd: Option<PathBuf>,
    /// Smart panels opened at startup (`--agents`, `--ports`, `--procs`).
    initial_panels: Vec<crate::smart::Kind>,
    frame: Frame,
    clipboard: Clipboard,
    layout: Layout,
    last_ime: Option<(i32, i32)>,
    last_title: String,
    /// Window is completely occluded (minimized, on another space…): pause all animations.
    occluded: bool,
    /// Epoch for the activity spinner steps and last drawn step.
    spin_epoch: Instant,
    /// Header titles scrolling to show their full text, and when the next frame is due.
    marquees: Vec<draw::Marquee>,
    /// Space tab titles scrolling on hover.
    space_marquees: Vec<draw::Marquee>,
    /// Motion state in the space bar (see `tabmotion`).
    space_motion: crate::tabmotion::TabMotion,
    marquee_wake: Option<Instant>,
    /// Cursor blink: last activity (typing, cursor move…), which caret blinks (`Caret`),
    /// and the opacity drawn in the last frame.
    /// Keys held down that a program wants to know when they are released, and its pane.
    keys_down: Vec<(winit::keyboard::PhysicalKey, usize)>,
    blink_epoch: Instant,
    blink_at: Option<Caret>,
    /// Whether the last frame delegated cursor blinking to Core Animation (see `blink`).
    blink_drawn: bool,
    /// Fade-in of the first prompt in visible panes: step drawn in the last frame.
    fade_drawn: Option<u64>,
    /// Scrollbars of visible panes: step drawn in the last frame.
    scrollbar_drawn: Option<u64>,
    exit: bool,
    /// Reason the last exit request was refused (unsaved edits that could not be saved).
    exit_refused: Option<String>,
    /// Changes panel (git diff), if open.
    diff: Option<crate::diffview::DiffView>,
    file_panel: Option<crate::diffview::DiffView>,
    /// Preview of the file under the mouse.
    peek: crate::peek::Peeker,
    /// Other windows (the current one lives in the fields above) and windows queued to open.
    others: Vec<windows::Win>,
    /// Currently focused pane (see `report_focus`) across all windows.
    focus_pane: Option<usize>,
    new_windows: Vec<windows::NewWindow>,
    /// Window activation order: `stamp` belongs to the current window.
    stamp_seq: u64,
    /// Session autosaves periodically (see `sessionglue::Autosave`).
    autosave: sessionglue::Autosave,
    stamp: u64,
    /// Smart panels (agents, ports, and processes): tree leaves just like terminals,
    /// shared across all windows (a tab can move between windows).
    smart: HashMap<usize, crate::smart::SmartPane>,
    /// Listening ports (polled on a background thread while the panel is visible).
    ports: smartglue::PortsState,
    /// Processes (also polled on a background thread while the panel is visible).
    procs: procglue::ProcsState,
    /// Agent notices inside the focused window, where they were drawn, and the hovered one.
    notices: Vec<crate::smart::Notice>,
    /// Last answered permission per pane (key, `last_output`, instant) to avoid double Enter.
    answered_permissions: HashMap<usize, (String, Option<Instant>, Instant)>,
    /// Newly released agent versions not yet shown (arrived while midterm was in the background).
    news: Vec<crate::updates::Updated>,
    notices_drawn: Vec<crate::smart::NoticeHit>,
    notice_hover: Option<(usize, crate::smart::NoticePart)>,
    /// Smart panel under the mouse.
    smart_hover: Option<usize>,
    /// Last repaint of the agents panel to refresh elapsed durations (per window).
    smart_tick: Option<Instant>,
    /// Highlight flash on the pane just jumped to (from the agents panel, a notice, or ⌘J).
    flash: Option<(usize, Instant)>,
    /// Last terminal bell attended to.
    bell_at: Option<Instant>,
    /// Layout transition for the current tab (see `motion`).
    layout_anim: Option<motion::LayoutAnim>,
    /// Switching spaces (see `motion::SpaceAnim`).
    space_anim: Option<motion::SpaceAnim>,
    /// Opening or closing the sidebar (see `motion::SideAnim`).
    side_anim: Option<motion::SideAnim>,
    /// Home screen fading out over what is underneath (`leave_home`): pane, home state,
    /// start instant, and whether it was cardless (alone in its space, full-width).
    home_leaving: Option<(usize, crate::home::Home, Instant, bool)>,
    /// Buttons fade in and out when hovered.
    hovers: crate::anim::Hover<HoverKey>,
    /// Recently closed panes drawn while animating out (`motion::Dying`).
    dying: Vec<motion::Dying>,
    /// `animate_layout` recorded the previous layout and is waiting for `relayout` to see what changed.
    layout_anim_pending: bool,
    /// Floating pane being moved or resized, and the hovered region of one.
    float_drag: Option<floatglue::FloatDrag>,
    float_hover: Option<(usize, floatglue::FloatHit)>,
    /// Agents sidebar (see `crate::sidebar`).
    sidebar: crate::sidebar::Sidebar,
    account_usage: crate::usage::Monitor,
    /// Conversations archived from the sidebar (across all windows).
    archive: crate::archive::Archive,
    /// Manually closed items that can be reopened (⌘Z, see `reopenglue`), across all windows.
    closed: reopenglue::Closed,
    /// Pending prompt queue per pane (up to 3 messages sent as each turn completes).
    queue: crate::queue::PromptQueue,
    /// Pane where a message was held back in case the agent was asking a question (see `prompt_agent`).
    prompt_doubt: Option<(usize, Instant)>,
    /// Home screens (see `crate::home`), keyed by the terminal they cover, across all windows.
    homes: HashMap<usize, crate::home::Home>,
    /// Agent commands waiting for their shell's first prompt (see `homeglue`).
    home_pending: HashMap<usize, (Vec<u8>, Instant)>,
    /// Models already loaded in this session and agents currently being queried.
    home_models: HashMap<crate::agents::Agent, Vec<crate::models::ModelOption>>,
    home_models_fetching: std::collections::HashSet<crate::agents::Agent>,
    home_models_fetched: std::collections::HashSet<crate::agents::Agent>,
    /// Active confirmation dialog (multiline paste warning or close confirmation).
    confirm: Option<ConfirmDialog>,
    /// Active right-click context menu.
    context_menu: Option<crate::contextmenu::ContextMenu>,
    /// Active single-line text input dialog (rename space, save layout, worktree, commit, file CRUD).
    input_dialog: Option<crate::promptinput::InputDialog>,
    /// Active full-text project content search modal (`⇧⌘G`).
    project_search: Option<crate::projectsearch::ProjectSearch>,
    /// Active global Quake/dropdown hotkey handle (when `quake_mode = true`).
    quake_hotkey: Option<crate::quake::HotkeyHandle>,
    /// Active voice dictation (from a home screen), if any.
    voice: Option<crate::voice::Voice>,
    /// Browser panes (see `webglue`), across all windows.
    webs: HashMap<usize, crate::webpane::WebPane>,
    /// Floating PiP viewers for `agent-browser`, across all windows.
    web_pips: HashMap<usize, crate::webpip::WebPip>,
    /// Terminal servers auto-opened in a browser.
    web_auto: webglue::AutoState,
    /// Browser pane under the mouse.
    web_hover: Option<usize>,
}

/// Same grid calculation when spawning and resizing the PTY.
/// How long a toast stays visible: `TOAST_FOR` for short ones; longer ones (paths, errors)
/// scale with reading time.
fn toast_time(text: &str) -> Duration {
    let extra = text.chars().count().saturating_sub(40) as u32;
    (TOAST_FOR + Duration::from_millis(50) * extra).min(TOAST_MAX)
}

fn grid_dims(rect: Rect, pad: f32, cell: (f32, f32)) -> Dims {
    let cols = ((rect.w - 2.0 * pad) / cell.0).floor().max(2.0) as usize;
    let rows = ((rect.h - 2.0 * pad) / cell.1).floor().max(1.0) as usize;
    Dims { cols, rows }
}

fn option_as_alt_mode(cfg: &Config) -> &str {
    cfg.option_as_alt.as_str()
}

fn cursor_shape(cfg: &Config) -> CursorShape {
    match cfg.cursor_style.as_str() {
        "beam" | "bar" => CursorShape::Beam,
        "underline" => CursorShape::Underline,
        _ => CursorShape::Block,
    }
}

/// Pane label: its directory ("~/Dev"), running command, and program title if set:
/// "~/Dev · vim notes.md". With an agent, only the topic of the request
/// ("Fix tests") or, before one is set, its name ("Claude Code").
fn pane_label(p: &Pane) -> String {
    let (path, cmd, title, agent) = label_parts(p);
    compose_label(path, cmd.as_deref(), title, agent.as_deref())
}

/// Pane topic if the program set a meaningful title (Claude Code summarizes your request):
/// the same title appended to the tab.
fn pane_topic(p: &Pane) -> Option<String> {
    let (path, cmd, title, agent) = label_parts(p);
    let cmd = cmd.as_deref().map(one_line).filter(|c| !c.is_empty());
    useful_title(path, cmd.as_deref(), title, agent.as_deref()).map(str::to_string)
}

/// Components of a pane label: directory, running command, program title, and agent.
fn label_parts(p: &Pane) -> (&str, Option<String>, Option<&str>, Option<String>) {
    let (integration, running, app) = p.label_meta();
    let title = p.title.as_deref().filter(|t| !t.is_empty());
    let (cmd, title) = match running {
        // With shell integration, the title only applies while the command that set it is running.
        Some((block, cmd)) if integration => (cmd, title.filter(|_| p.title_block == Some(block))),
        _ if integration => (None, None),
        _ => (None, title),
    };
    let agent =
        app.as_deref().map(crate::agentstatus::display_name).or_else(|| p.agent.map(crate::agentstatus::agent_name));
    let path = if p.cwd_path.is_empty() { &p.shell_name } else { &p.cwd_path };
    // Claude Code after `/goal` and Antigravity do not put the summary in the title: use theirs.
    let cmd_line = cmd.as_deref().map(one_line).filter(|c| !c.is_empty());
    let generic = useful_title(path, cmd_line.as_deref(), title, agent.as_deref()).is_none();
    let title = p.goal.goal().filter(|_| generic && agent.is_some()).or(title);
    (path, cmd, title, agent)
}

/// Collapses a multi-line command into a single line.
fn one_line(c: &str) -> String {
    c.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Joins directory, command, and title with " · ", omitting the title if redundant (`useful_title`).
/// With an agent (its logo and status are already shown beside it), shows only what it is doing:
/// the summary title or, until set, its name.
fn compose_label(path: &str, cmd: Option<&str>, title: Option<&str>, agent: Option<&str>) -> String {
    let cmd = cmd.map(one_line).filter(|c| !c.is_empty());
    if let Some(a) = agent {
        return useful_title(path, cmd.as_deref(), title, agent).unwrap_or(a).to_string();
    }
    let mut label = path.to_string();
    if let Some(c) = &cmd {
        label.push_str(" · ");
        label.push_str(c);
    }
    if let Some(t) = useful_title(path, cmd.as_deref(), title, agent) {
        label.push_str(" · ");
        label.push_str(t);
    }
    label
}

/// Returns the title if it adds information: not just the agent name ("Claude Code" before the
/// first message) and not repeating the directory or command (`cmd`, already single-line).
fn useful_title<'a>(path: &str, cmd: Option<&str>, title: Option<&'a str>, agent: Option<&str>) -> Option<&'a str> {
    let t = title.map(str::trim).filter(|t| !t.is_empty())?;
    let same = |x: &str| x.eq_ignore_ascii_case(t);
    let program = cmd.and_then(|c| c.split(' ').next()).map(|w| w.rsplit('/').next().unwrap_or(w));
    let redundant = same(path)
        || (path.len() > 1 && t.ends_with(path))
        || cmd.is_some_and(same)
        || program.is_some_and(same)
        || agent.is_some_and(same);
    (!redundant).then_some(t)
}

impl App {
    pub fn new(proxy: EventLoopProxy<UserEvent>, initial_cwd: Option<PathBuf>) -> App {
        let (cfg, startup_error) = Config::load();
        i18n::set_from(&cfg.language);
        crate::anim::set_enabled(cfg.animations);
        let theme = Theme::from_config(&cfg);
        let account_usage = crate::usage::Monitor::load(cfg.agent_quotas);
        App {
            cfg,
            theme,
            cfg_mtime: config::config_mtime(),
            preserve_saved_session: startup_error.is_some(),
            startup_error,
            proxy,
            gfx: None,
            panes: HashMap::new(),
            #[cfg(target_os = "macos")]
            dock_waiting: 0,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            mods: ModifiersState::empty(),
            #[cfg(any(windows, target_os = "linux"))]
            ctrl_shift: false,
            lalt: false,
            ralt: false,
            mouse: Mouse::default(),
            focused: true,
            search: None,
            palette: None,
            palette_scroll: 0,
            palette_hover: None,
            history: None,
            history_drawn: None,
            history_hover: None,
            history_wheel: 0.0,
            branches: None,
            branch_chip: None,
            prefs: None,
            prefs_wheel: 0.0,
            stats: None,
            remote: Default::default(),
            update: Default::default(),
            stats_data: None,
            stats_progress: None,
            sidebar_usage: crate::stats::WeekUsage::default(),
            sidebar_usage_due: None,
            sidebar_usage_loading: false,
            live_agent_projects: HashMap::new(),
            preedit: None,
            hovered_block: None,
            hovered_link: None,
            hovered_divider: None,
            hovered_chip: None,
            url_hover: None,
            toast: None,
            keycast: Default::default(),
            keycast_drawn: None,
            zoom: 0.0,
            initial_cwd,
            initial_panels: Vec::new(),
            frame: Frame::new(),
            clipboard: Default::default(),
            layout: Layout::default(),
            last_ime: None,
            last_title: String::new(),
            occluded: false,
            spin_epoch: Instant::now(),
            marquees: Vec::new(),
            space_marquees: Vec::new(),
            space_motion: Default::default(),
            marquee_wake: None,
            keys_down: Vec::new(),
            blink_epoch: Instant::now(),
            blink_at: None,
            blink_drawn: false,
            fade_drawn: None,
            scrollbar_drawn: None,
            exit: false,
            exit_refused: None,
            diff: None,
            file_panel: None,
            peek: Default::default(),
            others: Vec::new(),
            focus_pane: None,
            new_windows: Vec::new(),
            stamp_seq: 0,
            autosave: Default::default(),
            stamp: 0,
            smart: HashMap::new(),
            ports: Default::default(),
            procs: Default::default(),
            notices: Vec::new(),
            answered_permissions: HashMap::new(),
            news: Vec::new(),
            notices_drawn: Vec::new(),
            notice_hover: None,
            smart_hover: None,
            smart_tick: None,
            flash: None,
            bell_at: None,
            layout_anim: None,
            space_anim: None,
            side_anim: None,
            home_leaving: None,
            hovers: Default::default(),
            dying: Vec::new(),
            layout_anim_pending: false,
            float_drag: None,
            float_hover: None,
            homes: HashMap::new(),
            home_pending: HashMap::new(),
            home_models: HashMap::new(),
            home_models_fetching: std::collections::HashSet::new(),
            home_models_fetched: std::collections::HashSet::new(),
            confirm: None,
            context_menu: None,
            input_dialog: None,
            project_search: None,
            quake_hotkey: None,
            voice: None,
            webs: HashMap::new(),
            web_pips: HashMap::new(),
            web_auto: Default::default(),
            web_hover: None,
            sidebar: crate::sidebar::Sidebar::new(),
            account_usage,
            archive: crate::archive::Archive::load(),
            closed: Default::default(),
            queue: crate::queue::PromptQueue::new(),
            prompt_doubt: None,
        }
    }

    // ───────────────────────── Initialization ─────────────────────────

    /// `size`: content size and `pos`: top-left corner, in points.
    fn init_gfx(
        &self,
        el: &ActiveEventLoop,
        size: Option<LogicalSize<f64>>,
        pos: Option<winit::dpi::LogicalPosition<f64>>,
    ) -> Result<Gfx, String> {
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("midterm")
            .with_inner_size(size.or_else(bench::size).unwrap_or(LogicalSize::new(980.0, 640.0)))
            .with_min_inner_size(LogicalSize::new(360.0, 200.0))
            .with_transparent(self.cfg.background_opacity < 1.0)
            .with_active(!background());
        if let Some(p) = pos {
            attrs = attrs.with_position(p);
        }
        attrs = native::window_attrs(attrs, &self.cfg);

        // With animations off, create hidden first to suppress macOS's zoom-in open animation.
        let still = crate::anim::off();
        if still {
            attrs = attrs.with_visible(false);
        }
        let window = std::sync::Arc::new(el.create_window(attrs).map_err(|_| i18n::t(S::WindowFailed))?);
        if still {
            windows::set_window_animation(&window);
            windows::show_window(&window, !background());
        }
        // With "Displays have separate Spaces", macOS opens the window on the active display's
        // space (where the mouse is) and moves it there even when another was requested. Once
        // open, reposition it where requested (moving it to that display's space).
        if let Some(p) = pos {
            window.set_outer_position(p);
        }
        windows::keep_window_still(&window);
        // On Linux, the clipboard is bound to the windowing connection (Wayland or X11).
        self.clipboard.attach(el);
        let renderer = Renderer::new(&window).map_err(|e| i18n::tf(S::RendererFailed, &[&e]))?;
        let scale = window.scale_factor() as f32;
        let fonts = Fonts::load(self.cfg.font_family.as_deref(), self.font_size(), scale, self.cfg.line_height)?;
        window.set_ime_allowed(true);
        Ok(Gfx { window, renderer, fonts, scale, last_frame: Instant::now(), animation_due: None })
    }

    fn font_size(&self) -> f32 {
        (self.cfg.text_size() + self.zoom).clamp(6.0, 72.0)
    }

    /// Preloads fonts for the first window on a background thread (see `font::preload`):
    /// configured fonts, no zoom, at the main display's scale factor.
    pub fn preload_fonts() {
        crate::font::preload(|| {
            let cfg = Config::load().0;
            let size = cfg.text_size().clamp(6.0, 72.0);
            Some((cfg.font_family, size, crate::font::main_display_scale()?, cfg.line_height))
        });
    }

    // ───────────────────────── Utilities ─────────────────────────

    fn redraw(&self) {
        if let Some(g) = &self.gfx {
            g.request_redraw();
        }
    }

    /// `request_redraw` wakes the event loop even during WaitUntil. Animations share one
    /// deadline per window. Keyboard, mouse, and PTY still request immediate frames.
    /// The final step is painted even after the easing curve finishes.
    fn animate_after(&mut self, interval: Duration) {
        if let Some(g) = self.gfx.as_mut().filter(|_| !self.occluded) {
            let at = g.last_frame + interval;
            g.animation_due = Some(g.animation_due.map_or(at, |t| t.min(at)));
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        let now = Instant::now();
        // If one is already visible, replace it in place without re-entering.
        let shown = self.toast_presence(now).is_some_and(|k| k > 0.5);
        let born = if shown { now.checked_sub(TOAST_IN).unwrap_or(now) } else { now };
        let text = text.into();
        let until = now + toast_time(&text);
        self.toast = Some((text, born, until));
        self.redraw();
    }

    /// Visibility of the toast notification (0 to 1): enters quickly and fades out.
    fn toast_presence(&self, now: Instant) -> Option<f32> {
        let (_, born, until) = self.toast.as_ref()?;
        if crate::anim::off() {
            return Some(if now < *until { 1.0 } else { 0.0 });
        }
        let slow = crate::anim::slow();
        let k_in = now.saturating_duration_since(*born).as_secs_f32() / (TOAST_IN.as_secs_f32() * slow);
        let k_out = until.saturating_duration_since(now).as_secs_f32() / (TOAST_OUT.as_secs_f32() * slow);
        Some(crate::anim::ease_out(k_in).min(crate::anim::ease_in_out(k_out)))
    }

    fn focused_id(&self) -> Option<usize> {
        self.tabs.get(self.active).map(|t| t.focused)
    }

    /// Whether the active space only contains the home screen (without card chrome).
    pub(super) fn active_is_home(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|tab| {
            tab.root.floats.is_empty() && matches!(tab.root.tree, Node::Leaf { id, .. } if self.homes.contains_key(&id))
        })
    }

    /// Home screen is alone in the window (single space on home): shown cleanly across the
    /// full window, hiding the top bar until the mouse approaches.
    pub(super) fn bare_home(&self) -> bool {
        self.tabs.len() == 1 && self.active_is_home()
    }

    /// Whether to show spaces and subtle top-bar buttons: always when cards are open, with
    /// multiple spaces, or with remote control active. On home, when hovering near the top.
    pub(super) fn show_top_tools(&self) -> bool {
        if self.remote.link.is_some() || !self.bare_home() {
            return true;
        }
        let Some(g) = &self.gfx else { return false };
        !self.mouse.outside && self.mouse.pos.1 < draw::bar_height(&g.fonts, g.scale) * 1.4
    }

    fn focused_pane(&self) -> Option<&Pane> {
        self.focused_id().and_then(|id| self.panes.get(&id))
    }

    fn pane_visible(&self, id: usize) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.root.contains(id))
    }

    fn alt_is_meta(&self) -> bool {
        if !cfg!(target_os = "macos") {
            return true;
        }
        match option_as_alt_mode(&self.cfg) {
            "both" => true,
            "left" => self.lalt,
            "right" => self.ralt,
            _ => false,
        }
    }

    fn cmd_held(&self) -> bool {
        self.mods.super_key()
    }

    fn bar_inset(&self) -> f32 {
        let Some(g) = &self.gfx else { return 0.0 };
        if cfg!(target_os = "macos") && g.window.fullscreen().is_none() {
            (78.0 * g.scale).round()
        } else {
            (8.0 * g.scale).round()
        }
    }

    fn window_title(&self) -> String {
        let Some(tab) = self.tabs.get(self.active) else { return "midterm".into() };
        if self.homes.contains_key(&tab.focused) {
            return i18n::t(S::HomeTab).into();
        }
        self.panes
            .get(&tab.focused)
            .or_else(|| {
                let id = tab.root.find_pane(&|id| self.panes.contains_key(&id))?;
                self.panes.get(&id)
            })
            .map_or_else(|| "midterm".into(), pane_label)
    }

    fn spin_step(&self) -> u64 {
        self.spin_epoch.elapsed().as_millis() as u64 / draw::SPINNER_STEP_MS
    }

    /// The caret that should blink now: the focused terminal pane's cursor when visible and
    /// receiving keyboard input (no search, palette, or IME preedit), the home screen prompt
    /// caret, or the sidebar search caret when focused. It keeps blinking while Preferences
    /// is open so changes are visible immediately.
    fn blinking_cursor(&self) -> Option<Caret> {
        let overlay = self.search.is_some() || self.palette.is_some() || self.preedit.is_some();
        if !self.cfg.cursor_blink || !self.focused || self.occluded || overlay {
            return None;
        }
        if self.sidebar.focused {
            return self.sidebar.caret().filter(|_| self.sidebar_width() > 0.0).map(Caret::Sidebar);
        }
        // The queue composer draws its own steady caret, and the terminal's is then unfocused.
        if self.diff_focused() || self.diff_covers() || self.composer_pane().is_some() {
            return None;
        }
        let id = self.focused_id()?;
        if let Some(home) = self.homes.get(&id) {
            return home.caret().map(|(at, len)| Caret::Home(id, at, len));
        }
        let s = self.panes.get(&id)?.shared.lock();
        let term = &s.term;
        let point = term.grid().cursor.point;
        let row = point.line.0 + term.grid().display_offset() as i32;
        let on_screen = row >= 0 && (row as usize) < term.screen_lines();
        let blinks = term.cursor_style().blinking && term.mode().contains(TermMode::SHOW_CURSOR);
        (blinks && on_screen).then_some(Caret::Pane(id, point))
    }

    /// Cursor blink elapsed milliseconds, or `None` if not blinking. Resets to visible
    /// whenever the caret moves or changes.
    fn blink_ms(&mut self) -> Option<u64> {
        let at = self.blinking_cursor();
        if at != self.blink_at {
            self.blink_at = at;
            self.blink_epoch = Instant::now();
        }
        at.map(|_| self.blink_epoch.elapsed().as_millis() as u64)
    }

    fn write_focused(&mut self, bytes: impl Into<Vec<u8>>) {
        let bytes: Vec<u8> = bytes.into();
        self.write_each(|_| Some(bytes.clone()));
    }

    /// Terminals that receive what is typed: the focused one, or all of a space with broadcast.
    fn typing_targets(&self) -> Vec<usize> {
        let Some(focused) = self.focused_id() else { return Vec::new() };
        let mut ids = Vec::new();
        match self.tabs.get(self.active).filter(|t| t.broadcast && !self.homes.contains_key(&focused)) {
            Some(tab) => {
                tab.root.panes(&mut ids);
                ids.retain(|id| !self.homes.contains_key(id));
            },
            None => ids.push(focused),
        }
        ids
    }

    /// Writes to every target what `encode` gives for its mode: each program may have asked for a
    /// different keyboard or paste format.
    fn write_each(&mut self, encode: impl Fn(TermMode) -> Option<Vec<u8>>) {
        if self.file_panel.as_ref().is_some_and(|view| view.focused) {
            return;
        }
        let mut scrolled = false;
        for p in self.typing_targets().into_iter().filter_map(|id| self.panes.get(&id)) {
            let mut s = p.shared.lock();
            let Some(bytes) = encode(*s.term.mode()) else { continue };
            if s.term.grid().display_offset() != 0 {
                s.term.scroll_display(Scroll::Bottom);
                scrolled = true;
            }
            drop(s);
            p.write(bytes);
        }
        // Keep the cursor solid while typing. Only force an immediate redraw if we scrolled
        // back to the bottom or Core Animation was driving the blink; otherwise PTY echo repaints.
        self.blink_epoch = Instant::now();
        if scrolled || self.blink_drawn {
            self.redraw();
        }
    }

    /// Starts version update checks for Midterm and agents.
    pub fn start_updates(&mut self) {
        crate::notify::set_sound(self.cfg.notification_sound);
        if self.cfg.quake_mode && self.quake_hotkey.is_none() {
            self.quake_hotkey = crate::quake::register(&self.cfg.quake_hotkey, self.proxy.clone());
        }
        // Otherwise it goes unnoticed: agents never get the tools and updates need a manual download.
        if std::env::current_exe().is_ok_and(|exe| crate::os::translocated(&exe)) {
            self.toast(i18n::t(S::Translocated));
            if let Some((.., until)) = self.toast.as_mut() {
                *until = Instant::now() + TOAST_MAX;
            }
        }
        self.start_app_updates();
        crate::updates::start(self.proxy.clone(), self.cfg.update_agents);
    }

    pub fn configure_agent_tools(&self) {
        crate::mcp::set_enabled(self.cfg.agent_tools, &self.proxy);
        if self.cfg.agent_tools {
            crate::mcpsetup::start(self.proxy.clone());
        }
    }

    // ───────────────────────── Panes and tabs ─────────────────────────

    fn relayout(&mut self) {
        let x0 = self.sidebar_width();
        let bare = self.active_is_home();
        let show_tools = self.show_top_tools();
        let diff_covers = self.diff_covers();
        let space_infos = self.space_infos();
        let space_inset = self.space_bar_inset();
        let update_label = self.update.button_label();
        let Some(g) = &self.gfx else { return };
        let scale = g.scale;
        let size = g.window.inner_size();
        let (w, h) = (size.width as f32, size.height as f32);
        let remote_on = self.remote.link.is_some();
        let bar = draw::tab_bar_layout(
            &g.fonts,
            scale,
            w,
            space_inset,
            &space_infos,
            show_tools,
            remote_on,
            update_label.as_deref(),
        );
        windows::center_window_buttons(&g.window, bar.height / scale);
        let full = Rect::new(x0, bar.height, (w - x0).max(1.0), (h - bar.height).max(1.0));
        let area = match self.file_panel.as_mut().or(self.diff.as_mut()) {
            Some(d) => d.layout(full, g.fonts.cell_w, draw::fold_width(&g.fonts, scale)),
            None => full,
        };
        let content = if !bare && !diff_covers {
            let mx = (floatglue::CARD_MARGIN_PT * scale).round();
            let mt = (floatglue::CARD_TOP_PT * scale).round();
            Rect::new(area.x + mx, area.y + mt, (area.w - 2.0 * mx).max(1.0), (area.h - mt - mx).max(1.0))
        } else {
            area
        };
        let sizes = self.sizes();
        let g = self.gfx.as_ref().unwrap();
        let cell = (g.fonts.cell_w, g.fonts.cell_h);
        let pad = self.cfg.grid_pad(scale);
        let mut active_layout = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut focus_moved = false;
        let floats = self.layout_floats(content);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let mut raw_rects = Vec::new();
            let mut divs = Vec::new();
            let max = tab.maximized.filter(|id| tab.root.tree.contains(*id));
            tab.maximized = max;
            if let Some(id) = max {
                if tab.root.tree.contains(tab.focused) && tab.focused != id {
                    tab.focused = id;
                    focus_moved = true;
                }
                tab.root.layout_maximized(id, content, &sizes, &mut raw_rects, &mut divs);
            } else {
                tab.root.fit(content, &sizes, tab.focused);
                if tab.root.is_folded(tab.focused) {
                    if let Some(id) = tab.root.nearest_open(content, &sizes, tab.focused) {
                        tab.focused = id;
                        focus_moved = true;
                    }
                }
                tab.root.layout(content, &sizes, &mut raw_rects, &mut divs);
            }
            let solo = raw_rects.len() == 1 && floats.is_empty();
            let mut rects = Vec::with_capacity(raw_rects.len() + floats.len());
            let mut cards = Vec::new();
            let mut folded = Vec::new();
            for (id, slot) in raw_rects {
                let is_folded = max.map_or_else(|| tab.root.is_folded(id), |m| m != id);
                if is_folded {
                    folded.push(id);
                    rects.push((id, slot));
                } else if !bare {
                    let card = floatglue::FloatGeom::card(id, slot, max == Some(id), solo, scale);
                    cards.push(card);
                    rects.push((id, card.body));
                } else {
                    rects.push((id, slot));
                }
            }
            rects.extend(floats.iter().filter(|g| !g.pill).map(|g| (g.id, g.body)));
            for (id, r) in &rects {
                let is_folded = folded.contains(id);
                let Some(p) = self.panes.get_mut(id) else { continue };
                if is_folded {
                    continue;
                }
                p.done_folded = None;
                let dims = grid_dims(*r, pad, cell);
                // Sized for a mobile screen: keep it locked until released.
                if self.remote.holds(*id, dims) {
                    continue;
                }
                p.resize(dims, cell);
            }
            active_layout = (rects, divs, folded, cards);
        }
        let (panes, dividers, folded, cards) = active_layout;
        self.layout = Layout { content, sizes, panes, folded, dividers, bar: Some(bar), floats, cards };
        let folded = &self.layout.folded;
        if self.search.as_ref().is_some_and(|s| folded.contains(&s.pane)) {
            self.search = None;
        }
        if self.history.as_ref().is_some_and(|h| folded.contains(&h.pane)) {
            self.history = None;
        }
        if focus_moved {
            self.diff_follow_focus();
        }
        self.settle_layout_anim();
    }

    /// Card layout metrics in pixels: gap between cards, folded strip width, and minimum
    /// open card dimensions.
    fn sizes(&self) -> layout::Sizes {
        let Some(g) = self.gfx.as_ref() else { return layout::Sizes::default() };
        let pad = self.cfg.grid_pad(g.scale);
        if !self.active_is_home() {
            let hh = (floatglue::HEADER_PT * g.scale).round();
            let b = g.scale.round().max(1.0);
            return layout::Sizes {
                gap: (floatglue::CARD_GAP_PT * g.scale).round(),
                fold: draw::fold_width(&g.fonts, g.scale),
                min: (
                    MIN_PANE.0 * g.fonts.cell_w + 2.0 * pad + 2.0 * b,
                    MIN_PANE.1 * g.fonts.cell_h + 2.0 * pad + hh + b,
                ),
            };
        }
        layout::Sizes {
            gap: g.scale.round().max(1.0),
            fold: draw::fold_width(&g.fonts, g.scale),
            min: (MIN_PANE.0 * g.fonts.cell_w + 2.0 * pad, MIN_PANE.1 * g.fonts.cell_h + 2.0 * pad),
        }
    }

    /// Divider under the mouse, with hit tolerance for easy grabbing.
    fn divider_at(&self, x: f32, y: f32) -> Option<Divider> {
        let scale = self.gfx.as_ref()?.scale;
        if self.float_at(x, y).is_some() {
            return None;
        }
        let tol = (4.0 * scale).round();
        self.layout
            .dividers
            .iter()
            .filter(|d| d.index != Divider::FIXED)
            .filter_map(|d| {
                let r = d.rect;
                let dist = if d.horizontal {
                    (y >= r.y && y < r.y + r.h).then(|| (x - (r.x + r.w / 2.0)).abs())
                } else {
                    (x >= r.x && x < r.x + r.w).then(|| (y - (r.y + r.h / 2.0)).abs())
                }?;
                (dist <= tol + r.w.min(r.h) / 2.0).then_some((dist, *d))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, d)| d)
    }

    fn drag_divider(&mut self, x: f32, y: f32) {
        let Some((index, grab)) = self.mouse.divider else { return };
        let Some(d) = self.layout.dividers.iter().find(|d| d.index == index).copied() else { return };
        let size = if d.horizontal { x - grab - d.area.x } else { y - grab - d.area.y };
        let sizes = self.layout.sizes;
        if self.tabs.get_mut(self.active).is_some_and(|t| t.root.drag(index, d.area, &sizes, size)) {
            self.folds_changed();
        }
    }

    /// ⌃⌘ + arrows: moves the edge of the focused pane in that direction.
    fn resize_focused(&mut self, dir: Dir) {
        if self.maximized_here().is_some() {
            return;
        }
        let Some(id) = self.focused_id() else { return };
        let Some(g) = self.gfx.as_ref() else { return };
        let step = match dir {
            Dir::Left | Dir::Right => 2.0 * g.fonts.cell_w,
            Dir::Up | Dir::Down => g.fonts.cell_h,
        };
        let (content, sizes) = (self.layout.content, self.layout.sizes);
        self.animate_layout();
        if self.tabs.get_mut(self.active).is_some_and(|t| t.root.resize_pane(content, &sizes, id, dir, step)) {
            self.folds_changed();
        }
    }

    /// Called after moving a divider that may have folded or unfolded panes (`relayout` ensures
    /// focus and overlays do not stay on a folded pane).
    fn folds_changed(&mut self) {
        self.relayout();
        self.redraw();
    }

    /// Unfolds the pane if folded, restoring it to a readable width shared with its row.
    fn unfold_pane(&mut self, id: usize) -> bool {
        if self.maximize_switch(id) {
            return true;
        }
        if !self.tabs.get_mut(self.active).is_some_and(|t| t.root.unfold(id)) {
            return false;
        }
        // Snapshot current visuals (`self.layout`, before the tree change) for animation.
        self.animate_layout();
        self.mouse.folded = None;
        self.relayout();
        self.redraw();
        true
    }

    fn equalize_panes(&mut self) {
        self.animate_layout();
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.maximized = None;
            t.root.equalize();
            self.relayout();
            self.redraw();
        }
    }

    #[cfg(target_os = "macos")]
    fn sync_dock_badge(&mut self) {
        let waiting = self.panes.values().filter(|p| p.activity() == Activity::Waiting).count();
        if self.dock_waiting != waiting {
            self.dock_waiting = waiting;
            native::dock_waiting(waiting);
        }
    }

    fn structure_changed(&mut self) {
        #[cfg(target_os = "macos")]
        self.sync_dock_badge();
        if self.space_motion.cancel() {
            self.set_cursor_icon(CursorIcon::Default);
        }
        self.animate_layout();
        if self.file_panel.as_ref().and_then(|v| v.file.as_ref()).is_some_and(|f| !self.pane_visible(f.pane))
            && self.save_page()
        {
            self.file_panel = None;
        }
        if self.search.as_ref().is_some_and(|s| !self.panes.contains_key(&s.pane) || !self.pane_visible(s.pane)) {
            self.search = None;
        }
        self.hovered_block = None;
        self.hovered_link = None;
        self.hovered_divider = None;
        self.mouse.divider = None;
        self.peek.clear();
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.activity = None;
        }
        self.relayout();
        self.diff_follow_focus();
        self.redraw();
    }

    /// Content area below the top bar.
    fn content_rect(&self) -> Option<Rect> {
        let g = self.gfx.as_ref()?;
        let size = g.window.inner_size();
        let x0 = self.sidebar_width();
        let bar_h = draw::bar_height(&g.fonts, g.scale);
        let (w, h) = (size.width as f32, size.height as f32);
        let area = self.diff_split(Rect::new(x0, bar_h, (w - x0).max(1.0), (h - bar_h).max(1.0)));
        if !self.active_is_home() {
            let mx = (floatglue::CARD_MARGIN_PT * g.scale).round();
            let mt = (floatglue::CARD_TOP_PT * g.scale).round();
            let hh = (floatglue::HEADER_PT * g.scale).round();
            let b = g.scale.round().max(1.0);
            Some(Rect::new(
                area.x + mx + b,
                area.y + mt + hh,
                (area.w - 2.0 * mx - 2.0 * b).max(1.0),
                (area.h - mt - mx - hh - b).max(1.0),
            ))
        } else {
            Some(area)
        }
    }

    /// Rows and columns that fit in a rectangle, for a new terminal.
    fn dims_for(&self, r: Rect) -> Dims {
        let Some(g) = self.gfx.as_ref() else { return Dims { cols: 80, rows: 24 } };
        grid_dims(r, self.cfg.grid_pad(g.scale), (g.fonts.cell_w, g.fonts.cell_h))
    }

    fn spawn_pane(&mut self, cwd: Option<PathBuf>, dims: Dims) -> Option<usize> {
        self.gfx.as_ref()?;
        let id = self.next_id;
        self.next_id += 1;
        self.spawn_pane_as(id, cwd, dims, None).then_some(id)
    }

    /// Spawns terminal `id`; `restore` holds state from the previous session (see `sessionglue`).
    fn spawn_pane_as(
        &mut self,
        id: usize,
        cwd: Option<PathBuf>,
        dims: Dims,
        restore: Option<crate::restore::Restored>,
    ) -> bool {
        #[cfg(windows)]
        let shell = crate::pane::windows::SHELL.get().or(self.cfg.shell.as_ref()).cloned();
        #[cfg(unix)]
        let shell = self.cfg.shell.clone();
        self.spawn_profile(id, cwd, dims, restore, shell)
    }

    fn spawn_profile(
        &mut self,
        id: usize,
        cwd: Option<PathBuf>,
        dims: Dims,
        restore: Option<crate::restore::Restored>,
        shell: Option<String>,
    ) -> bool {
        let Some(g) = self.gfx.as_ref() else { return false };
        let cell = (g.fonts.cell_w, g.fonts.cell_h);
        let opts = SpawnOptions {
            cwd,
            shell,
            integration: self.cfg.shell_integration,
            #[cfg(unix)]
            prompt: self.cfg.prompt != "shell",
            #[cfg(unix)]
            autosuggest: self.cfg.autosuggest,
            scrollback: self.cfg.scrollback,
            cursor: cursor_shape(&self.cfg),
            cursor_blink: self.cfg.cursor_blink,
            #[cfg(unix)]
            dark: self.theme.dark,
            restore,
        };
        match Pane::spawn(id, opts, dims, cell, self.proxy.clone()) {
            Ok(mut p) => {
                p.refresh_cwd_label();
                self.panes.insert(id, p);
                true
            },
            Err(e) => {
                self.toast(i18n::tf(S::ShellFailed, &[&e]));
                false
            },
        }
    }

    fn new_tab(&mut self, cwd: Option<PathBuf>) {
        if self.active_is_home() && cwd.is_none() {
            let id = self.tabs[self.active].focused;
            if self.homes.get(&id).is_some_and(|h| h.is_empty()) {
                if let Some(h) = self.homes.remove(&id) {
                    self.leave_home(id, h);
                }
                self.set_cursor_icon(CursorIcon::Default);
                self.blink_epoch = Instant::now();
                self.structure_changed();
                return;
            }
        }
        self.open_terminal(cwd, None);
    }

    fn open_terminal(&mut self, cwd: Option<PathBuf>, beside: Option<usize>) {
        let cwd = cwd.or_else(|| beside.and_then(|id| self.panes.get(&id)).or_else(|| self.term_pane())?.cwd());
        let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
        if let Some(id) = self.spawn_pane(cwd, dims) {
            if beside.is_some() {
                self.sidebar.blur();
                self.search = None;
            }
            self.insert_auto_card(id, beside);
        }
    }

    fn split(&mut self, horizontal: bool) {
        let Some(mut cur) = self.focused_id() else { return };
        // From a floating pane, add the new pane to the tiled tree next to the last one.
        if let Some(t) = self.tabs.get(self.active).filter(|t| t.root.float(cur).is_some()) {
            let mut ids = Vec::new();
            t.root.tree.panes(&mut ids);
            cur = *ids.last().unwrap_or(&cur);
        }
        // Splitting restores the maximized pane so the new pane appears beside it.
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.maximized = None;
        }
        let cwd = self.panes.get(&cur).or_else(|| self.term_pane()).and_then(|p| p.cwd());
        // Predict the new pane's final size after splitting so the shell spawns at the right
        // dimensions and does not have to redraw the prompt.
        let dims = if self.layout.panes.iter().any(|(id, _)| *id == cur) {
            const PREVIEW: usize = usize::MAX;
            let mut preview = self.tabs[self.active].root.clone();
            preview.split(cur, PREVIEW, horizontal);
            let mut rects = Vec::new();
            preview.layout(self.layout.content, &self.layout.sizes, &mut rects, &mut Vec::new());
            rects
                .iter()
                .find(|(id, _)| *id == PREVIEW)
                .map(|(_, r)| self.dims_for(floatglue::FloatGeom::card(PREVIEW, *r, false, false, self.scale()).body))
        } else {
            None
        }
        .unwrap_or(Dims { cols: 80, rows: 24 });
        if let Some(id) = self.spawn_pane(cwd, dims) {
            let tab = &mut self.tabs[self.active];
            tab.root.split(cur, id, horizontal);
            tab.focused = id;
            self.structure_changed();
        }
    }

    fn close_pane(&mut self, id: usize) {
        let was_bare_home = self.bare_home();
        let last_cwd = self.panes.get(&id).and_then(|p| p.cwd());
        if let Some(ti) = self.tabs.iter().position(|t| t.root.contains(id)) {
            if ti == self.active {
                self.bury(id);
            }
            let tab = &mut self.tabs[ti];
            let root = std::mem::replace(&mut tab.root, Node::leaf(usize::MAX).into());
            match root.remove(id) {
                Some(n) => {
                    tab.root = n;
                    if tab.focused == id {
                        let mut ids = Vec::new();
                        tab.root.panes(&mut ids);
                        let open = ids.iter().rev().find(|id| !tab.root.is_folded(**id));
                        tab.focused = *open.or(ids.last()).unwrap();
                    }
                },
                None => {
                    if ti == self.active && self.tabs.len() > 1 {
                        self.animate_space(if ti + 1 < self.tabs.len() { ti + 1 } else { ti - 1 });
                    }
                    self.tabs.remove(ti);
                    if ti < self.active {
                        self.active -= 1;
                    }
                    if self.active >= self.tabs.len() {
                        self.active = self.tabs.len().saturating_sub(1);
                    }
                },
            }
        }
        let (pane, home) = (self.panes.remove(&id), self.homes.remove(&id));
        self.closed.adopt(id, pane, home);
        self.smart.remove(&id);
        self.web_closed(id);
        self.notices.retain(|n| n.pane != id && n.clipboard_pane() != Some(id));
        self.queue.clear_pane(id);
        self.close_orphan_tab();
        // Closing the last card returns to a clean home screen (closing from home closes the
        // window in `reap_windows`).
        if self.tabs.is_empty() && !was_bare_home && homeglue::at_start(self.cfg.start_screen) {
            self.new_home_tab(last_cwd);
            return;
        }
        // A window with no panes left is closed in `reap_windows`.
        if !self.tabs.is_empty() {
            self.structure_changed();
        }
    }

    /// Active agents on the canvas are archived first (see `archive_on_close`).
    fn close_tab(&mut self, ti: usize) {
        if ti >= self.tabs.len() {
            return;
        }
        let mut ids = Vec::new();
        self.tabs[ti].root.panes(&mut ids);
        self.archive_on_close(&ids);
        if ti == self.active && self.tabs.len() > 1 {
            // Slide in the neighboring space (right, taking its slot, or previous) while the
            // closed one animates out as on a space switch.
            self.animate_space(if ti + 1 < self.tabs.len() { ti + 1 } else { ti - 1 });
            if self.space_anim.is_some() {
                for &id in &ids {
                    self.bury(id);
                }
            }
        }
        self.tabs.remove(ti);
        for id in ids {
            let (pane, home) = (self.panes.remove(&id), self.homes.remove(&id));
            self.closed.adopt(id, pane, home);
            self.smart.remove(&id);
            if let Some(w) = self.webs.remove(&id) {
                self.web_bury(id, w);
            }
            self.web_pip_close_owner(id);
        }
        if ti < self.active {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        if !self.tabs.is_empty() {
            self.structure_changed();
        }
    }

    /// Focuses the pane, unfolding it first if folded.
    fn focus_pane(&mut self, id: usize) {
        self.sidebar.blur();
        // Set focus before unfolding so if space is tight, another column folds instead of this one.
        let prev = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.root.contains(id))
            .map(|t| std::mem::replace(&mut t.focused, id));
        self.unfold_pane(id);
        if prev.is_some_and(|p| p != id) {
            if self.search.as_ref().is_some_and(|s| s.pane != id) {
                self.search = None;
            }
            self.diff_follow_focus();
            self.redraw();
        }
    }

    fn focus_dir(&mut self, dir: Dir) {
        if let Some(cur) = self.focused_id() {
            if let Some(n) = layout::neighbor(&self.layout.panes, cur, dir) {
                self.focus_pane(n);
            }
        }
    }

    fn cycle_pane(&mut self, delta: i32) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let mut ids = Vec::new();
        t.root.panes(&mut ids);
        // Folded panes (and pills) are skipped: open them via click or ⌘⌥ + arrows.
        ids.retain(|&id| id == t.focused || (!t.root.is_folded(id) && t.root.float(id).is_none_or(|f| !f.pill)));
        if let Some(i) = ids.iter().position(|&x| x == t.focused) {
            let n = ids.len() as i32;
            let next = ids[((i as i32 + delta).rem_euclid(n)) as usize];
            self.focus_pane(next);
        }
    }

    fn cycle_card(&mut self, delta: i32) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let mut ids = Vec::new();
        t.root.panes(&mut ids);
        ids.retain(|&id| id == t.focused || t.root.float(id).is_none_or(|f| !f.pill));
        if let Some(i) = ids.iter().position(|&x| x == t.focused) {
            let n = ids.len() as i32;
            let next = ids[((i as i32 + delta).rem_euclid(n)) as usize];
            self.focus_pane(next);
        }
    }

    // ───────────────────────── Actions ─────────────────────────

    fn do_action(&mut self, a: Action) {
        match a {
            Action::NewTab => self.new_tab(None),
            #[cfg(windows)]
            Action::NewShell(shell) => {
                let cwd = self.term_pane().and_then(|p| p.cwd());
                let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
                let id = self.next_id;
                self.next_id += 1;
                if self.spawn_profile(id, cwd, dims, None, Some(shell.into())) {
                    self.insert_auto_card(id, None);
                }
            },
            Action::NewSpace => self.new_space(None),
            Action::NewSession => self.new_home_tab(None),
            Action::NewWindow => {
                let cwd = self.term_pane().and_then(|p| p.cwd()).unwrap_or_else(config::home_dir);
                let pos = self.cascade();
                self.new_windows.push(windows::NewWindow { cwd: Some(cwd), tab: None, pos, size: None, zoom: 0.0 });
            },
            Action::MoveTabToWindow => self.tab_to_new_window(),
            Action::CloseTab => self.ask_close_tab(self.active),
            Action::ClosePane => {
                if let Some(id) = self.focused_id() {
                    self.ask_close_pane(id);
                }
            },
            Action::ReopenClosed => {
                self.reopen_closed();
            },
            Action::SplitRight => self.split(true),
            Action::SplitDown => self.split(false),
            Action::NextTab => {
                if self.tabs.len() > 1 {
                    self.select_tab((self.active + 1) % self.tabs.len());
                } else {
                    self.cycle_card(1);
                }
            },
            Action::PrevTab => {
                if self.tabs.len() > 1 {
                    self.select_tab((self.active + self.tabs.len() - 1) % self.tabs.len());
                } else {
                    self.cycle_card(-1);
                }
            },
            Action::NextPane => self.cycle_pane(1),
            Action::EqualizePanes => self.equalize_panes(),
            Action::MaximizePane => self.toggle_maximize(),
            Action::FloatPane => self.toggle_float(),
            Action::Find => self.find_here(),
            Action::SearchAgents => self.search_agents(),
            Action::SearchInFiles => self.open_project_search(),
            Action::Clear => self.clear(),
            Action::CopyLastOutput => self.copy_block(true),
            Action::CopyLastCommand => self.copy_block(false),
            Action::RerunLast => self.rerun_last(),
            Action::PrevBlock => self.select_block(-1),
            Action::NextBlock => self.select_block(1),
            Action::ZoomIn => self.set_zoom(self.zoom + 1.0),
            Action::ZoomOut => self.set_zoom(self.zoom - 1.0),
            Action::ZoomReset => self.set_zoom(0.0),
            Action::ToggleTheme => {
                self.cfg.theme = if self.theme.dark { "light".into() } else { "dark".into() };
                self.theme = self.build_theme();
                self.redraw_all();
            },
            Action::ToggleStream => self.toggle_stream(),
            Action::ToggleStreamKeys => self.toggle_stream_keys(),
            Action::ToggleBroadcast => {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.broadcast = !t.broadcast;
                    let on = t.broadcast;
                    self.toast(i18n::t(if on { S::BroadcastOnToast } else { S::BroadcastOffToast }));
                    self.redraw();
                }
            },
            Action::ToggleLigatures => {
                let old = self.cfg.clone();
                self.cfg.ligatures = !self.cfg.ligatures;
                let _ = prefs::save(&prefs::changed_keys(&old, &self.cfg));
                self.apply_config(&old);
                self.redraw_all();
            },
            Action::ToggleQuake => {
                if let Some(g) = &self.gfx {
                    crate::quake::toggle_window(&g.window, self.cfg.quake_height);
                }
            },
            Action::RenameSpace => {
                if let Some(uid) = self.tabs.get(self.active).map(|t| t.uid) {
                    self.prompt_rename_space(uid);
                }
            },
            Action::SaveLayout => self.prompt_save_layout(),
            Action::NewWorktree => self.prompt_new_worktree(),
            Action::ExportOutput => {
                if let Some(id) = self.focused_id() {
                    self.export_pane_output(id);
                }
            },
            Action::Preferences => self.toggle_prefs(),
            Action::CheckUpdates => self.check_app_updates(true),
            Action::Stats => self.toggle_stats(),
            Action::Remote => self.open_remote_card(),
            Action::RevokeRemote => self.remote_revoke(false),
            Action::OpenConfig => {
                let path = Config::ensure_file();
                platform::open_text(&path);
            },
            Action::ReloadConfig => self.reload_config(true),
            Action::SelectAll => {
                if let Some(p) = self.focused_pane() {
                    let mut s = p.shared.lock();
                    let top = s.term.topmost_line();
                    let bottom = s.term.bottommost_line();
                    let last = s.term.last_column();
                    let mut sel = Selection::new(SelectionType::Simple, Point::new(top, Column(0)), Side::Left);
                    sel.update(Point::new(bottom, last), Side::Right);
                    s.term.selection = Some(sel);
                }
                self.redraw();
            },
            Action::ToggleFullscreen => {
                if let Some(g) = &self.gfx {
                    let fs = g.window.fullscreen().is_some();
                    g.window.set_fullscreen(if fs { None } else { Some(Fullscreen::Borderless(None)) });
                }
            },
            Action::Changes => self.toggle_diff(),
            Action::Files => self.toggle_files(),
            Action::Agents => self.sidebar_shortcut(),
            Action::Ports => self.smart_shortcut(crate::smart::Kind::Ports),
            Action::Procs => self.smart_shortcut(crate::smart::Kind::Procs),
            Action::JumpAgent => self.jump_to_agent(),
            Action::QueuePrompt => self.open_queue_composer(),
            Action::Quit => {
                if self.should_confirm_quit() {
                    self.confirm = Some(ConfirmDialog::new(
                        i18n::t(S::ConfirmQuitTitle).into(),
                        i18n::t(S::ConfirmQuitBody).into(),
                        i18n::t(S::ConfirmQuitButton).into(),
                        true,
                        PendingAction::Quit,
                    ));
                    self.redraw();
                } else {
                    self.exit = true;
                }
            },
        }
    }

    fn handle_menu(&mut self, action: crate::menu::MenuAction) {
        use crate::menu::MenuAction;

        self.switch_to_front();
        match action {
            MenuAction::About => crate::menu::show_about(),
            MenuAction::CheckForUpdates => self.do_action(Action::CheckUpdates),
            MenuAction::Preferences => self.do_action(Action::Preferences),
            MenuAction::OpenConfig => self.do_action(Action::OpenConfig),
            MenuAction::ReloadConfig => self.do_action(Action::ReloadConfig),
            MenuAction::Quit => self.do_action(Action::Quit),

            MenuAction::NewSpace => self.do_action(Action::NewSpace),
            MenuAction::NewSession => self.do_action(Action::NewSession),
            MenuAction::NewTab => self.do_action(Action::NewTab),
            MenuAction::NewWindow => self.do_action(Action::NewWindow),
            MenuAction::SplitRight => self.do_action(Action::SplitRight),
            MenuAction::SplitDown => self.do_action(Action::SplitDown),
            MenuAction::ClosePane => {
                if self.active_reader().is_some_and(|d| d.focused) {
                    self.close_diff();
                } else {
                    self.do_action(Action::ClosePane);
                }
            },
            MenuAction::CloseTab => self.do_action(Action::CloseTab),
            MenuAction::CloseWindow => self.close_window(),

            MenuAction::Undo => {
                // When editing in the changes panel, undo text edits; otherwise undo the last
                // close, but only when the mouse is over the tabs (see `reopenglue::undo_close`).
                if self.active_reader().is_none_or(|d| !(d.focused && d.editing())) {
                    self.undo_close();
                } else if let Some(i) = self
                    .active_reader_mut()
                    .filter(|d| d.focused && d.editing())
                    .and_then(|d| d.edit_cmd("z", false, None))
                {
                    self.diff_intent(i);
                }
            },
            MenuAction::Redo => {
                if let Some(i) = self
                    .active_reader_mut()
                    .filter(|d| d.focused && d.editing())
                    .and_then(|d| d.edit_cmd("z", true, None))
                {
                    self.diff_intent(i);
                }
            },
            MenuAction::Cut => {
                if let Some(id) = self.home_focused() {
                    if let Some(i) = self.homes.get_mut(&id).and_then(|h| h.menu_edit("x")) {
                        self.home_intent(id, i);
                    }
                } else if self.web_address_edit("x") {
                } else if let Some(i) = self
                    .active_reader_mut()
                    .filter(|d| d.focused && d.editing())
                    .and_then(|d| d.edit_cmd("x", false, None))
                {
                    self.diff_intent(i);
                }
            },
            MenuAction::Copy => {
                if let Some(id) = self.home_focused() {
                    if let Some(i) = self.homes.get_mut(&id).and_then(|h| h.menu_edit("c")) {
                        self.home_intent(id, i);
                    }
                } else if self.web_address_edit("c") {
                } else if self.active_reader().is_some_and(|d| d.focused) {
                    if self.active_reader().is_some_and(|d| d.editing()) {
                        if let Some(i) = self.active_reader_mut().and_then(|d| d.edit_cmd("c", false, None)) {
                            self.diff_intent(i);
                        }
                    } else if let Some(path) = self.active_reader().and_then(|d| d.current_path()) {
                        self.diff_intent(crate::diffview::Intent::Copy(path));
                    }
                } else if !self.copy_selection() && self.focused_pane().is_some_and(|p| p.selected_block.is_some()) {
                    self.copy_block(true);
                }
            },
            MenuAction::Paste => self.paste(),
            MenuAction::SelectAll => {
                if let Some(id) = self.home_focused() {
                    if let Some(i) = self.homes.get_mut(&id).and_then(|h| h.menu_edit("a")) {
                        self.home_intent(id, i);
                    }
                } else if self.web_address_edit("a") {
                } else if let Some(i) = self
                    .active_reader_mut()
                    .filter(|d| d.focused && d.editing())
                    .and_then(|d| d.edit_cmd("a", false, None))
                {
                    self.diff_intent(i);
                } else {
                    self.do_action(Action::SelectAll);
                }
            },
            MenuAction::Find => self.find_here(),
            MenuAction::SearchAgents => self.do_action(Action::SearchAgents),
            MenuAction::FindNext => {
                if !self.page_find(Some(1)) && self.home_focused().is_none() {
                    self.search_step(Direction::Left);
                }
            },
            MenuAction::FindPrev => {
                if !self.page_find(Some(-1)) && self.home_focused().is_none() {
                    self.search_step(Direction::Right);
                }
            },
            MenuAction::Clear => {
                if self.home_focused().is_none() {
                    self.do_action(Action::Clear);
                }
            },

            MenuAction::Palette => {
                if self.palette.is_some() {
                    self.palette = None;
                    self.redraw();
                } else {
                    self.open_palette();
                }
            },
            MenuAction::Agents => self.do_action(Action::Agents),
            MenuAction::Changes => self.do_action(Action::Changes),
            MenuAction::Files => self.do_action(Action::Files),
            MenuAction::Ports => self.do_action(Action::Ports),
            MenuAction::Procs => self.do_action(Action::Procs),
            MenuAction::Stats => self.do_action(Action::Stats),
            MenuAction::Remote => self.do_action(Action::Remote),
            MenuAction::ZoomIn => {
                if !self.web_zoom(1) {
                    self.do_action(Action::ZoomIn);
                }
            },
            MenuAction::ZoomOut => {
                if !self.web_zoom(-1) {
                    self.do_action(Action::ZoomOut);
                }
            },
            MenuAction::ZoomReset => {
                if !self.web_zoom(0) {
                    self.do_action(Action::ZoomReset);
                }
            },
            MenuAction::ToggleTheme => self.do_action(Action::ToggleTheme),
            MenuAction::ToggleStream => self.do_action(Action::ToggleStream),
            MenuAction::ToggleStreamKeys => self.do_action(Action::ToggleStreamKeys),
            MenuAction::ToggleFullscreen => self.do_action(Action::ToggleFullscreen),

            MenuAction::JumpAgent => self.do_action(Action::JumpAgent),
            MenuAction::QueuePrompt => self.do_action(Action::QueuePrompt),
            MenuAction::PrevBlock => {
                if let Some(id) = self.home_focused() {
                    if let Some(i) = self.homes.get_mut(&id).and_then(|h| h.menu_edit("up")) {
                        self.home_intent(id, i);
                    }
                } else if self.active_reader().is_some_and(|d| d.focused) {
                    let i = self.active_reader_mut().map_or(crate::diffview::Intent::None, |d| d.edge(false));
                    self.diff_intent(i);
                } else {
                    self.do_action(Action::PrevBlock);
                }
            },
            MenuAction::NextBlock => {
                if let Some(id) = self.home_focused() {
                    if let Some(i) = self.homes.get_mut(&id).and_then(|h| h.menu_edit("down")) {
                        self.home_intent(id, i);
                    }
                } else if self.active_reader().is_some_and(|d| d.focused) {
                    let i = self.active_reader_mut().map_or(crate::diffview::Intent::None, |d| d.edge(true));
                    self.diff_intent(i);
                } else {
                    self.do_action(Action::NextBlock);
                }
            },
            MenuAction::CopyLastOutput => self.do_action(Action::CopyLastOutput),
            MenuAction::CopyLastCommand => self.do_action(Action::CopyLastCommand),
            MenuAction::RerunLast => self.do_action(Action::RerunLast),
            MenuAction::EqualizePanes => self.do_action(Action::EqualizePanes),
            MenuAction::MaximizePane => self.do_action(Action::MaximizePane),
            MenuAction::FloatPane => self.do_action(Action::FloatPane),

            MenuAction::NextTab => self.do_action(Action::NextTab),
            MenuAction::PrevTab => self.do_action(Action::PrevTab),
            MenuAction::MoveTabToWindow => self.do_action(Action::MoveTabToWindow),
            MenuAction::NextPane => self.do_action(Action::NextPane),

            MenuAction::OpenManual => platform::open(i18n::t(S::ManualUrl)),
            MenuAction::ReportIssue => platform::open(crate::menu::ISSUES_URL),
            MenuAction::OpenGitHub => platform::open(crate::menu::REPO_URL),
        }
    }

    fn open_queue_composer(&mut self) {
        let Some(id) =
            self.focused_id().filter(|id| self.panes.contains_key(id)).or_else(|| self.agent_pane_in_active_tab())
        else {
            return;
        };
        if self.queue.len(id) >= crate::queue::MAX_QUEUED {
            self.toast(i18n::t(S::QueueFull));
            return;
        }
        self.queue.open(id);
        self.focus_composer(id);
    }

    /// Gives the keyboard to the queue composer of pane `id`.
    fn focus_composer(&mut self, id: usize) {
        if let Some(d) = self.active_reader_mut() {
            d.focused = false;
        }
        self.focus_pane(id);
        self.redraw();
    }

    /// Pane whose queue composer has the keyboard. An open composer in a pane without focus keeps
    /// its draft but receives nothing: keys, composed text, and pastes all go by this.
    fn composer_pane(&self) -> Option<usize> {
        let id = self.queue.editing_pane().filter(|&id| self.focused_id() == Some(id))?;
        (!self.sidebar.focused && !self.diff_focused()).then_some(id)
    }

    /// Text for the queue composer (composed, pasted, or dropped). Returns true if consumed.
    fn composer_text(&mut self, text: &str) -> bool {
        let consumed = self.composer_pane().is_some() && self.queue.insert(text);
        if consumed {
            self.redraw();
        }
        consumed
    }

    /// Pane running an agent in the active tab, or the tab's first terminal.
    pub(super) fn agent_pane_in_active_tab(&self) -> Option<usize> {
        let tab = self.tabs.get(self.active)?;
        let mut ids = Vec::new();
        tab.root.panes(&mut ids);
        ids.iter()
            .copied()
            .find(|id| self.panes.get(id).is_some_and(|p| p.agent.is_some() || !p.shared.lock().program.is_empty()))
            .or_else(|| ids.into_iter().find(|id| self.panes.contains_key(id)))
    }

    /// First pane in the active tab running an agent. Used for auto-submitted prompts with
    /// Enter (diff review, "Point & ask"): in a shell, `ssh`, or REPL those lines would
    /// execute as commands.
    pub(super) fn agent_in_active_tab(&self) -> Option<usize> {
        let tab = self.tabs.get(self.active)?;
        let mut ids = Vec::new();
        tab.root.panes(&mut ids);
        ids.into_iter().find(|id| self.panes.get(id).is_some_and(|p| p.agent.is_some()))
    }

    /// Handles a terminal emulator event for pane `pid`.
    fn term_event(&mut self, pid: usize, e: TermEvent) {
        let Some(p) = self.panes.get_mut(&pid) else { return };
        match e {
            TermEvent::Title(t) => {
                // Agents animate the leading prefix of their title while working: strip it
                // so we only repaint when the actual text changes.
                let title = Some(crate::pane::clean_title(&t));
                let block = p.label_meta().1.map(|(id, _)| id);
                if p.title != title || p.title_block != block {
                    p.set_title(title, block);
                    self.redraw();
                }
            },
            TermEvent::ResetTitle => {
                p.set_title(None, None);
                self.redraw();
            },
            TermEvent::ClipboardStore(_, text) => self.clipboard.set(&text),
            // Primary selection is independent from the system clipboard.
            TermEvent::ClipboardLoad(ClipboardType::Clipboard, f) => self.request_clipboard_load(pid, f),
            TermEvent::ColorRequest(i, f) => {
                let c = {
                    let s = p.shared.lock();
                    draw::query_color(i, &self.theme, s.term.colors())
                };
                p.reply(f(c.to_rgb()));
            },
            TermEvent::TextAreaSizeRequest(f) => {
                let (cw, ch) = self.gfx.as_ref().map(|g| (g.fonts.cell_w, g.fonts.cell_h)).unwrap_or((8.0, 16.0));
                let ws = WindowSize {
                    num_lines: p.dims.rows as u16,
                    num_cols: p.dims.cols as u16,
                    cell_width: cw as u16,
                    cell_height: ch as u16,
                };
                p.reply(f(ws));
            },
            TermEvent::Bell => {
                // A program can ring it in a loop.
                const EVERY: Duration = Duration::from_millis(250);
                if self.bell_at.is_some_and(|at| at.elapsed() < EVERY) {
                    return;
                }
                self.bell_at = Some(Instant::now());
                match self.cfg.bell.as_str() {
                    "sound" => crate::os::beep(),
                    "visual" => {
                        self.flash = Some((pid, Instant::now()));
                        self.redraw();
                    },
                    _ => {},
                }
                if !self.focused {
                    if let Some(g) = &self.gfx {
                        g.window.request_user_attention(Some(UserAttentionType::Informational));
                    }
                }
            },
            _ => {},
        }
    }

    /// Checks which agent is running in the pane (see `Pane::refresh_agent`) and records its
    /// project if it just started. Returns `true` if it changed.
    fn refresh_agent(&mut self, pane: usize) -> bool {
        let Some(p) = self.panes.get_mut(&pane) else { return false };
        if !p.refresh_agent() {
            return false;
        }
        if let Some(dir) = p.agent.and_then(|_| p.cwd()) {
            self.record_agent_project(&dir);
        }
        true
    }

    /// Sends a prompt to a specific pane (see `Pane::send_prompt`). Returns `false` if gone or
    /// if its agent is waiting for permission/input (`pane_waiting`): Enter would answer it.
    pub(super) fn send_prompt_to_pane(&self, pane: usize, text: &str) -> bool {
        self.panes.get(&pane).is_some_and(|p| p.send_prompt(text))
    }

    /// Sends an external prompt to a pane's agent (from mobile, diff review, or browser), where
    /// it may not be obvious it is waiting for input. Returns the error reason for display.
    pub(super) fn prompt_agent(&mut self, pane: usize, text: &str) -> Result<(), S> {
        /// Window during which retrying bypasses the `asking` heuristic warning.
        const INSIST: Duration = Duration::from_secs(60);
        let Some(p) = self.panes.get(&pane) else { return Err(S::DiffNoAgent) };
        let insists = self.prompt_doubt.take().is_some_and(|(id, at)| id == pane && at.elapsed() < INSIST);
        if !insists && p.may_be_asking() {
            self.prompt_doubt = Some((pane, Instant::now()));
            return Err(S::AgentMayAsk);
        }
        match p.send_prompt(text) {
            true => Ok(()),
            false if p.waiting() => Err(S::AgentAnswerFirst),
            false => Err(S::DiffNoAgent),
        }
    }

    /// Whether the pane's agent is waiting for user input. Used to explain unsent prompts.
    pub(super) fn pane_waiting(&self, pane: usize) -> bool {
        self.panes.get(&pane).is_some_and(Pane::waiting)
    }

    fn set_zoom(&mut self, z: f32) {
        let base = self.cfg.text_size();
        self.zoom = z.clamp(6.0 - base, 72.0 - base);
        self.rebuild_fonts();
    }

    fn rebuild_fonts(&mut self) {
        let size = self.font_size();
        let family = self.cfg.font_family.clone();
        let lh = self.cfg.line_height;
        let Some(g) = self.gfx.as_mut() else { return };
        match Fonts::new(family.as_deref(), size, g.scale, lh) {
            Ok(f) => {
                g.fonts = f;
                g.renderer.clear_glyphs();
            },
            Err(e) => {
                self.toast(e);
                return;
            },
        }
        self.relayout();
        self.redraw();
    }

    fn reload_config(&mut self, force: bool) {
        let mtime = config::config_mtime();
        if !force && mtime == self.cfg_mtime {
            return;
        }
        self.cfg_mtime = mtime;
        let (cfg, err) = Config::load();
        // A partially saved TOML file must not alter privacy preferences.
        if let Some(e) = err {
            self.toast(e);
            return;
        }
        let old = std::mem::replace(&mut self.cfg, cfg);
        self.apply_config(&old);
        self.toast(i18n::t(if force { S::ConfigReloaded } else { S::ConfigApplied }));
    }

    /// Builds the theme from config and background opacity (including the tab bar).
    fn build_theme(&self) -> Theme {
        let mut t = Theme::from_config(&self.cfg);
        t.chrome = t.chrome.alpha(self.cfg.background_opacity);
        t
    }

    fn apply_window_opacity(&self) {
        let Some(g) = &self.gfx else { return };
        let translucent = self.cfg.background_opacity < 1.0;
        g.window.set_transparent(translucent);
        g.renderer.set_opaque(!translucent);
        g.window.set_blur(translucent && self.cfg.background_blur);
    }

    /// Applies `self.cfg` live; `old` is the previous configuration.
    fn apply_config(&mut self, old: &Config) {
        i18n::set_from(&self.cfg.language);
        crate::anim::set_enabled(self.cfg.animations);
        if self.cfg.language != old.language {
            crate::menu::rebuild();
        }
        if self.cfg.check_updates && !old.check_updates {
            self.update_auto_enabled();
        } else if !self.cfg.check_updates {
            self.update.next_check = None;
        }
        if self.cfg.agent_tools != old.agent_tools {
            self.configure_agent_tools();
        }
        if self.cfg.isolated_browser != old.isolated_browser {
            self.web_restart();
        }
        if self.cfg.agent_quotas != old.agent_quotas {
            self.account_usage = crate::usage::Monitor::load(self.cfg.agent_quotas);
        }
        if self.cfg.clipboard_read != old.clipboard_read {
            self.notices.retain(|n| n.clipboard.is_none());
        }
        crate::updates::set_enabled(self.cfg.update_agents);
        crate::notify::set_sound(self.cfg.notification_sound);
        if self.cfg.quake_mode != old.quake_mode || self.cfg.quake_hotkey != old.quake_hotkey {
            self.quake_hotkey = if self.cfg.quake_mode {
                crate::quake::register(&self.cfg.quake_hotkey, self.proxy.clone())
            } else {
                None
            };
        }
        self.theme = self.build_theme();
        let tc = pane::term_config(self.cfg.scrollback, cursor_shape(&self.cfg), self.cfg.cursor_blink);
        for p in self.panes.values() {
            p.shared.lock().term.set_options(tc.clone());
        }
        let home = self.cur_id();
        for id in self.window_ids() {
            self.switch_to(id);
            self.apply_config_window(old);
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
    }

    /// Per-window part of `apply_config`.
    fn apply_config_window(&mut self, old: &Config) {
        if let Some(g) = &self.gfx {
            native::apply_config(&g.window, &self.cfg);
        }
        self.apply_window_opacity();
        if old.animations != self.cfg.animations {
            if let Some(g) = &self.gfx {
                windows::set_window_animation(&g.window);
            }
        }
        if !self.cfg.show_keys() {
            self.keycast.clear();
        }
        let font_changed = old.font_family != self.cfg.font_family
            || old.text_size() != self.cfg.text_size()
            || old.line_height != self.cfg.line_height;
        if font_changed {
            self.rebuild_fonts();
        } else {
            self.relayout();
            self.redraw();
        }
    }

    // ───────────────────────── Preferences ─────────────────────────

    /// Toggles stream mode and persists it, just like from Preferences.
    fn toggle_stream(&mut self) {
        let mut cfg = self.cfg.clone();
        cfg.stream_mode = !cfg.stream_mode;
        let on = cfg.stream_mode;
        self.prefs_intent(prefs::Intent::Apply { cfg, save_from: Some(self.cfg.clone()) });
        self.toast(i18n::t(if on { S::StreamOn } else { S::StreamOff }));
    }

    /// Toggles the keycast overlay in stream mode and saves it. If stream mode was off and
    /// keys are enabled, enables stream mode as well.
    fn toggle_stream_keys(&mut self) {
        let mut cfg = self.cfg.clone();
        let on = !cfg.show_keys();
        cfg.stream_keys = on;
        let stream_on = on && !cfg.stream_mode;
        if stream_on {
            cfg.stream_mode = true;
        }
        self.prefs_intent(prefs::Intent::Apply { cfg, save_from: Some(self.cfg.clone()) });
        self.toast(i18n::t(match (on, stream_on) {
            (true, true) => S::StreamOn,
            (true, false) => S::StreamKeysOn,
            (false, _) => S::StreamKeysOff,
        }));
    }

    /// Stream mode: records a key in the keycast overlay. Typed text is only shown when already
    /// visible on screen: in midterm's UI or at the shell prompt, never inside programs or
    /// while reading a password.
    fn cast_key(&mut self, cast: crate::keycast::Cast) {
        let focused = self.focused_id();
        let ui = self.prefs.is_some()
            || self.palette.is_some()
            || self.search.is_some()
            || focused.is_some_and(|id| self.smart.contains_key(&id));
        let pane = self.focused_pane();
        if !ui && pane.is_some_and(Pane::reading_secret) {
            return;
        }
        if matches!(cast, crate::keycast::Cast::Text(_)) && !ui && !pane.is_some_and(|p| p.shared.lock().at_prompt) {
            return;
        }
        self.keycast.push(cast);
        self.redraw();
    }

    fn toggle_prefs(&mut self) {
        match self.prefs.take() {
            // Closing while a picker is open reverts the live preview.
            Some(mut p) if p.picking() => self.prefs_intent(p.key(prefs::Key::Escape, &self.cfg)),
            Some(_) => {},
            None => {
                self.palette = None;
                self.prefs = Some(Prefs::new());
            },
        }
        self.redraw();
    }

    fn prefs_intent(&mut self, intent: prefs::Intent) {
        match intent {
            prefs::Intent::Nothing => return,
            prefs::Intent::Redraw => {},
            prefs::Intent::Close => self.prefs = None,
            prefs::Intent::OpenFile => {
                self.prefs = None;
                self.do_action(Action::OpenConfig);
            },
            prefs::Intent::Apply { cfg, save_from } => {
                if let Some(base) = save_from {
                    match prefs::save(&prefs::changed_keys(&base, &cfg)) {
                        // Avoids reloading what we just wrote when returning to the window.
                        Ok(()) => self.cfg_mtime = config::config_mtime(),
                        Err(e) => {
                            self.toast(e);
                            // Do not enable permissions that failed to persist.
                            if cfg.agent_tools && !self.cfg.agent_tools
                                || !cfg.isolated_browser && self.cfg.isolated_browser
                                || cfg.update_agents && !self.cfg.update_agents
                                || cfg.agent_quotas && !self.cfg.agent_quotas
                                || cfg.clipboard_read == "allow" && self.cfg.clipboard_read != "allow"
                            {
                                return;
                            }
                        },
                    }
                }
                if cfg.text_size() != self.cfg.text_size() {
                    self.zoom = 0.0;
                }
                let old = std::mem::replace(&mut self.cfg, cfg);
                self.apply_config(&old);
            },
        }
        self.redraw();
    }

    fn prefs_key(&mut self, ev: &KeyEvent) {
        use prefs::Key as K;
        let m = self.mods;
        if m.super_key() {
            match ev.key_without_modifiers().as_ref() {
                Key::Character(",") | Key::Character("w") => self.toggle_prefs(),
                Key::Character("q") => self.exit = true,
                _ => {},
            }
            return;
        }
        let ctrl = |c: &str| m.control_key() && ev.key_without_modifiers().as_ref() == Key::Character(c);
        let k = match &ev.logical_key {
            Key::Named(NamedKey::ArrowUp) => K::Up,
            Key::Named(NamedKey::ArrowDown) => K::Down,
            Key::Named(NamedKey::ArrowLeft) => K::Left,
            Key::Named(NamedKey::ArrowRight) => K::Right,
            Key::Named(NamedKey::PageUp) => K::PageUp,
            Key::Named(NamedKey::PageDown) => K::PageDown,
            Key::Named(NamedKey::Home) => K::Home,
            Key::Named(NamedKey::End) => K::End,
            Key::Named(NamedKey::Tab) if m.shift_key() => K::BackTab,
            Key::Named(NamedKey::Tab) => K::Tab,
            Key::Named(NamedKey::Enter) => K::Enter,
            Key::Named(NamedKey::Escape) => K::Escape,
            Key::Named(NamedKey::Backspace) => K::Backspace,
            _ if ctrl("p") => K::Up,
            _ if ctrl("n") => K::Down,
            _ if m.control_key() => return,
            _ => match ev.text.as_deref() {
                Some(t) if !t.is_empty() && !t.chars().any(|c| c.is_control()) => K::Text(t.to_string()),
                _ => return,
            },
        };
        let Some(p) = self.prefs.as_mut() else { return };
        let intent = p.key(k, &self.cfg);
        self.prefs_intent(intent);
    }

    fn copy_selection(&mut self) -> bool {
        let text = self.focused_pane().and_then(|p| p.shared.lock().term.selection_to_string());
        match text.filter(|t| !t.is_empty()) {
            Some(t) => {
                self.clipboard.set(&t);
                true
            },
            None => false,
        }
    }

    fn paste(&mut self) {
        let pasted = self.clipboard.paste();
        self.paste_from(&pasted);
    }

    /// Pastes where typing would land, in the same order as `on_key`.
    fn paste_from(&mut self, pasted: &clipboard::Paste) {
        let text = match pasted {
            clipboard::Paste::Text(t) => t.clone(),
            clipboard::Paste::Files(paths) => input::quote_paths(paths, self.focused_shell()),
            // No text to paste: an empty paste signals Claude Code (and other terminal apps)
            // to read the image from the clipboard, matching iTerm2 and Ghostty.
            clipboard::Paste::Image => String::new(),
            clipboard::Paste::Empty => return,
        };
        if self.overlay_text(&text)
            || self.diff_paste(&text)
            || self.sidebar_text(&text)
            || self.composer_text(&text)
            || self.search_text(&text)
            || self.web_text(text.trim())
        {
            return;
        }
        match pasted {
            clipboard::Paste::Files(paths) if self.home_paths(paths) || text.is_empty() => {},
            clipboard::Paste::Image if self.home_focused().is_some() => {},
            _ if self.home_text(&text) => {},
            _ => self.paste_text(&text),
        }
    }

    /// Pastes text into the focused pane using bracketed paste if requested; empty text is
    /// skipped otherwise.
    /// File dropped onto the window: sent to the pane under the mouse, focusing (and unfolding)
    /// it if needed. Sent as a paste (not keystrokes) so Claude Code recognizes dropped images.
    fn drop_file(&mut self, path: PathBuf) {
        let at = self.gfx.as_ref().and_then(|g| windows::mouse_in_window(&g.window));
        if at.is_some_and(|(x, y)| self.file_panel.as_ref().is_some_and(|view| view.contains(x, y))) {
            return;
        }
        if let Some(id) = at.and_then(|(x, y)| self.pane_at(x, y).map(|(id, _)| id).or_else(|| self.folded_at(x, y))) {
            if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
                d.focused = false;
                self.redraw();
            }
            self.focus_pane(id);
        }
        if self.home_paths(std::slice::from_ref(&path)) {
            return;
        }
        let quoted = input::quote_paths(&[path], self.focused_shell());
        if !quoted.is_empty() {
            self.paste_text(&format!("{quoted} "));
        }
    }

    fn focused_shell(&self) -> &str {
        self.focused_pane().map_or("", |p| &p.shell_name)
    }

    fn paste_text(&mut self, text: &str) {
        if self.composer_text(text) {
            return;
        }
        let Some(p) = self.focused_pane() else { return };
        let mode = *p.shared.lock().term.mode();
        if text.is_empty() && !mode.contains(TermMode::BRACKETED_PASTE) {
            return;
        }
        let clean = input::plain_text(text);
        // Without bracketed paste, each line break runs what precedes it.
        let runs = |id: &usize| {
            self.panes.get(id).is_some_and(|p| !p.shared.lock().term.mode().contains(TermMode::BRACKETED_PASTE))
        };
        if self.cfg.confirm_multiline_paste && clean.contains('\n') && self.typing_targets().iter().any(runs) {
            let Some(pane) = self.focused_id() else { return };
            let title = match clean.lines().count() {
                1 => i18n::t(S::ConfirmPasteLine).into(),
                n => i18n::tf(S::ConfirmPasteTitle, &[&n]),
            };
            let first = clean.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
            let action = PendingAction::Paste { pane, text: clean };
            self.confirm = Some(ConfirmDialog::new(title, first, i18n::t(S::ConfirmPasteButton).into(), false, action));
            self.redraw();
            return;
        }
        self.write_each(|mode| Some(input::paste_bytes(text, mode)));
    }

    /// Closes tab `ti`, asking first if the user wants it (`confirm_close`).
    fn ask_close_tab(&mut self, ti: usize) {
        let Some(uid) = self.tabs.get(ti).map(|t| t.uid) else { return };
        if self.should_confirm_tab(ti) {
            self.confirm_closing(PendingAction::CloseTab(uid), self.tab_busy(ti));
        } else {
            self.close_tab_uid(uid);
        }
    }

    fn ask_close_pane(&mut self, id: usize) {
        if self.should_confirm_pane(id) {
            self.confirm_closing(PendingAction::ClosePane(id), self.pane_busy(id));
        } else {
            self.close_pane_by_hand(id);
        }
    }

    fn ask_close_other_tabs(&mut self, uid: u64) {
        let others = || (0..self.tabs.len()).filter(|&ti| self.tabs[ti].uid != uid);
        if others().any(|ti| self.should_confirm_tab(ti)) {
            let busy = others().any(|ti| self.tab_busy(ti));
            self.confirm_closing(PendingAction::CloseOtherTabs(uid), busy);
        } else {
            self.close_other_tabs(uid);
        }
    }

    fn confirm_closing(&mut self, action: PendingAction, busy: bool) {
        self.confirm = Some(ConfirmDialog::new(
            i18n::t(S::ConfirmCloseTitle).into(),
            i18n::t(if busy { S::ConfirmCloseBody } else { S::ConfirmCloseAny }).into(),
            i18n::t(S::ConfirmCloseButton).into(),
            true,
            action,
        ));
        self.redraw();
    }

    fn close_tab_uid(&mut self, uid: u64) {
        let Some(ti) = self.tabs.iter().position(|t| t.uid == uid) else { return };
        match self.focused_id() {
            // The only tab: its active card.
            Some(id) if self.tabs.len() == 1 && !self.bare_home() => self.close_pane_by_hand(id),
            _ => self.close_tab_by_hand(ti),
        }
    }

    fn close_other_tabs(&mut self, uid: u64) {
        let others: Vec<u64> = self.tabs.iter().map(|t| t.uid).filter(|u| *u != uid).collect();
        // If that one is gone, closing "the others" would close them all.
        if others.len() == self.tabs.len() {
            return;
        }
        for other in others {
            if let Some(ti) = self.tabs.iter().position(|t| t.uid == other) {
                self.close_tab_by_hand(ti);
            }
        }
    }

    fn pane_busy(&self, id: usize) -> bool {
        self.panes.get(&id).is_some_and(|p| {
            if p.agent.is_some() {
                return true;
            }
            let s = p.shared.lock();
            s.running().is_some() || (!s.at_prompt && !s.program.is_empty())
        })
    }

    fn should_confirm_pane(&self, id: usize) -> bool {
        match self.cfg.confirm_close.as_str() {
            "always" => true,
            "running" => self.pane_busy(id),
            _ => false,
        }
    }

    fn should_confirm_tab(&self, ti: usize) -> bool {
        match self.cfg.confirm_close.as_str() {
            "always" => true,
            "running" => self.tab_busy(ti),
            _ => false,
        }
    }

    fn tab_busy(&self, ti: usize) -> bool {
        self.tabs.get(ti).is_some_and(|t| {
            let mut ids = Vec::new();
            t.root.panes(&mut ids);
            ids.into_iter().any(|id| self.pane_busy(id))
        })
    }

    fn should_confirm_quit(&self) -> bool {
        match self.cfg.confirm_close.as_str() {
            "always" => !self.panes.is_empty(),
            "running" => self.panes.keys().any(|&id| self.pane_busy(id)),
            _ => false,
        }
    }

    fn handle_confirm_intent(&mut self, intent: crate::confirm::Intent) {
        use crate::confirm::Intent;
        let action = match intent {
            Intent::None => return,
            Intent::Cancel => None,
            Intent::Confirm(action) => Some(action),
        };
        self.confirm = None;
        match action {
            None => {},
            Some(PendingAction::Paste { pane, text }) => {
                // It was confirmed for that pane, not for whichever has the focus now.
                if self.focused_id() == Some(pane) {
                    self.write_each(|mode| Some(input::paste_bytes(&text, mode)));
                }
            },
            Some(PendingAction::ClosePane(id)) => self.close_pane_by_hand(id),
            Some(PendingAction::CloseTab(uid)) => self.close_tab_uid(uid),
            Some(PendingAction::CloseOtherTabs(uid)) => self.close_other_tabs(uid),
            Some(PendingAction::Quit) => self.exit = true,
            Some(PendingAction::Git(root, op)) => self.git_start(root, op),
        }
        self.redraw();
    }

    /// Copies the output (or command) of the selected block, or the latest finished block.
    fn copy_block(&mut self, output: bool) {
        let Some(p) = self.focused_pane() else { return };
        let selected = p.selected_block;
        let text = {
            let s = p.shared.lock();
            if !s.integration {
                drop(s);
                self.toast(i18n::t(S::BlocksNeedZsh));
                return;
            }
            let spans = blocks::spans(&s.term);
            let target = match selected {
                Some(id) => spans.iter().find(|sp| sp.id == id).copied(),
                None => spans.iter().rev().find(|sp| s.block(sp.id).is_some_and(|b| b.finished.is_some())).copied(),
            };
            target.map(|sp| {
                if output {
                    blocks::span_output(&s.term, &sp)
                } else {
                    s.block(sp.id)
                        .and_then(|b| b.command.clone())
                        .unwrap_or_else(|| blocks::rows_text(&s.term, sp.start, sp.cmd_end))
                }
            })
        };
        match text {
            Some(t) => {
                let lines = t.lines().count();
                self.clipboard.set(&t);
                if output {
                    self.toast(i18n::plural(lines, S::OutputCopied1, S::OutputCopiedN));
                } else {
                    self.toast(i18n::t(S::CommandCopied));
                }
            },
            None => self.toast(i18n::t(S::NoFinishedCommand)),
        }
    }

    /// Reruns the last command verbatim. If not known to be exact, inserts it without executing;
    /// if it cannot be typed (something is running and would read it), copies it instead.
    fn rerun_last(&mut self) {
        let last = self.focused_pane().and_then(|p| {
            let s = p.shared.lock();
            let b = s.last_finished()?;
            let cmd = b.command.clone().filter(|c| !c.is_empty())?;
            let bytes = input::command_bytes(&p.shell_name, &cmd, b.exact, *s.term.mode());
            Some((cmd, s.ready(), bytes))
        });
        match last {
            Some((_, true, Some(bytes))) => self.write_focused(bytes),
            Some((cmd, ready, _)) => {
                self.clipboard.set(&cmd);
                self.toast(i18n::t(if ready { S::CommandCopied } else { S::CommandRunningCopied }));
            },
            None => self.toast(i18n::t(S::NoPreviousCommand)),
        }
    }

    fn select_block(&mut self, dir: i32) {
        let Some(id) = self.focused_id() else { return };
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let mut s = pane.shared.lock();
        if !s.integration {
            drop(s);
            self.toast(i18n::t(S::BlocksNeedZsh));
            return;
        }
        let spans: Vec<_> = blocks::spans(&s.term)
            .into_iter()
            .filter(|sp| s.block(sp.id).is_some_and(|b| b.started.is_some()))
            .collect();
        if spans.is_empty() {
            return;
        }
        let cur = pane.selected_block.and_then(|id| spans.iter().position(|sp| sp.id == id));
        let mut moved = false;
        let next = match (cur, dir < 0) {
            (None, true) => Some(spans.len() - 1),
            (None, false) => None,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) => (i + 1 < spans.len()).then_some(i + 1),
        };
        match next {
            Some(i) => {
                let sp = spans[i];
                pane.selected_block = Some(sp.id);
                let rows = s.term.screen_lines() as i32;
                let off = s.term.grid().display_offset() as i32;
                let (top, bottom) = (-off, rows - 1 - off);
                if sp.start < top || sp.end > bottom {
                    let desired = (-sp.start).clamp(0, s.term.history_size() as i32);
                    s.term.scroll_display(Scroll::Delta(desired - off));
                    moved = true;
                }
            },
            None => {
                pane.selected_block = None;
                moved = s.term.grid().display_offset() != 0;
                s.term.scroll_display(Scroll::Bottom);
            },
        }
        drop(s);
        if moved {
            pane.scrolled();
        }
        self.redraw();
    }

    fn clear(&mut self) {
        let Some(p) = self.focused_pane() else { return };
        let send_ctrl_l = {
            let mut s = p.shared.lock();
            if s.term.mode().contains(TermMode::ALT_SCREEN) {
                return;
            }
            let at_shell = s.at_prompt || !s.integration;
            s.term.selection = None;
            s.images.clear();
            s.term.grid_mut().clear_history();
            if at_shell {
                s.term.clear_screen(ClearMode::All);
                s.term.grid_mut().clear_history();
            }
            at_shell
        };
        if send_ctrl_l {
            p.write(vec![0x0c]);
        }
        if let Some(id) = self.focused_id() {
            if let Some(p) = self.panes.get_mut(&id) {
                p.selected_block = None;
            }
        }
        self.redraw();
    }

    // ───────────────────────── Search ─────────────────────────

    /// ⌘F: searches in the focused pane (or page). If the sidebar is focused, focus returns
    /// to the pane: use ⇧⌘F to search agents.
    fn find_here(&mut self) {
        if self.sidebar.focused {
            self.sidebar.blur();
            self.redraw();
        }
        if !self.page_find(None) && self.home_focused().is_none() {
            self.open_search();
        }
    }

    fn open_search(&mut self) {
        if let Some(id) = self.focused_id().filter(|id| self.panes.contains_key(id)) {
            if self.search.as_ref().is_none_or(|s| s.pane != id) {
                self.search = Some(Search::new(id));
            }
            self.redraw();
        }
    }

    fn update_search(&mut self) {
        let Some(s) = self.search.as_mut() else { return };
        let Some(p) = self.panes.get(&s.pane) else { return };
        if s.query.is_empty() {
            s.needle = None;
            s.current = None;
            s.count = 0;
            s.index = None;
            self.redraw();
            return;
        }
        s.needle = crate::search::Needle::with(&s.query, s.opts);
        let mut t = p.shared.lock();
        if let Some(needle) = &s.needle {
            let origin = Point::new(t.term.bottommost_line(), t.term.last_column());
            s.current = crate::search::next(&t.term, needle, origin, Direction::Left);
            if let Some(m) = &s.current {
                let pt = *m.start();
                t.term.scroll_to_point(pt);
            }
        }
        if s.current.is_some() {
            s.recount(&t.term);
        } else {
            s.count = 0;
            s.index = None;
        }
        drop(t);
        self.redraw();
    }

    fn search_step(&mut self, dir: Direction) {
        let Some(s) = self.search.as_mut() else { return };
        let Some(p) = self.panes.get(&s.pane) else { return };
        let Some(needle) = &s.needle else { return };
        let mut t = p.shared.lock();
        let origin = match (&s.current, dir) {
            (Some(m), Direction::Left) => m.start().sub(&t.term, Boundary::None, 1),
            (Some(m), Direction::Right) => m.end().add(&t.term, Boundary::None, 1),
            (None, _) => Point::new(t.term.bottommost_line(), t.term.last_column()),
        };
        s.current = crate::search::next(&t.term, needle, origin, dir);
        if let Some(m) = &s.current {
            let pt = *m.start();
            t.term.scroll_to_point(pt);
        }
        // Recount matches: new output may have arrived since the last step.
        if s.current.is_some() {
            s.recount(&t.term);
        } else {
            s.count = 0;
            s.index = None;
        }
        drop(t);
        self.redraw();
    }

    /// Search bar bounds, if visible.
    fn search_layout(&self) -> Option<draw::SearchLayout> {
        let (g, s) = (self.gfx.as_ref()?, self.search.as_ref()?);
        if self.diff_covers() {
            return None;
        }
        let r = self.layout.rect_of(s.pane)?;
        Some(draw::search_layout(&g.fonts, g.scale, r))
    }

    /// Search bar button under (x, y), if clickable: ↑ and ↓ require matches.
    fn search_button_at(&self, x: f32, y: f32) -> Option<SearchButton> {
        let has = self.search.as_ref().is_some_and(|s| s.count > 0);
        self.search_layout()?.button_at(x, y).filter(|b| {
            matches!(b, SearchButton::Close | SearchButton::Case | SearchButton::WholeWord | SearchButton::Regex) || has
        })
    }

    fn set_search_hover(&mut self, b: Option<SearchButton>) {
        if let Some(s) = self.search.as_mut().filter(|s| s.hover != b) {
            s.hover = b;
            self.redraw();
        }
    }

    /// Returns true if the key was consumed by the search bar.
    fn search_key(&mut self, ev: &KeyEvent) -> bool {
        let shift = self.mods.shift_key();
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.search = None;
                self.redraw();
            },
            Key::Named(NamedKey::Enter) => self.search_step(if shift { Direction::Right } else { Direction::Left }),
            Key::Named(NamedKey::ArrowUp) => self.search_step(Direction::Left),
            Key::Named(NamedKey::ArrowDown) => self.search_step(Direction::Right),
            Key::Named(NamedKey::Backspace) => {
                if let Some(s) = self.search.as_mut() {
                    s.query.pop();
                }
                self.update_search();
            },
            _ => {
                if self.mods.alt_key() && !self.mods.control_key() && !self.mods.super_key() {
                    if let Key::Character(c) = ev.key_without_modifiers().as_ref() {
                        match c.to_ascii_lowercase().as_str() {
                            "c" => {
                                if let Some(s) = self.search.as_mut() {
                                    s.opts.case = !s.opts.case;
                                }
                                self.update_search();
                                return true;
                            },
                            "w" => {
                                if let Some(s) = self.search.as_mut() {
                                    s.opts.word = !s.opts.word;
                                }
                                self.update_search();
                                return true;
                            },
                            "r" => {
                                if let Some(s) = self.search.as_mut() {
                                    s.opts.regex = !s.opts.regex;
                                }
                                self.update_search();
                                return true;
                            },
                            _ => {},
                        }
                    }
                }
                if self.mods.control_key() {
                    return false;
                }
                match ev.text.as_deref() {
                    Some(t) if !t.chars().any(|c| c.is_control()) => {
                        if let Some(s) = self.search.as_mut() {
                            s.query.push_str(t);
                        }
                        self.update_search();
                    },
                    _ => return false,
                }
            },
        }
        true
    }

    // ───────────────────────── Palette ─────────────────────────

    fn open_palette(&mut self) {
        let cwd = self.focused_pane().and_then(|p| p.cwd()).or_else(|| {
            let tab = self.tabs.get(self.active)?;
            let mut ids = Vec::new();
            tab.root.panes(&mut ids);
            ids.into_iter().find_map(|id| self.panes.get(&id).and_then(|p| p.cwd()))
        });
        self.palette = Some(Palette::with_extras(
            cwd.as_deref(),
            self.remote.link.is_some(),
            self.focused_shell(),
            &self.cfg.keybindings,
            &self.cfg.snippets,
        ));
        self.palette_scroll = 0;
        self.palette_hover = None;
        self.redraw();
    }

    /// Current palette bounds (matching the drawing calculation).
    fn palette_layout(&self) -> Option<draw::PaletteLayout> {
        let (g, pal) = (self.gfx.as_ref()?, self.palette.as_ref()?);
        let top = self.layout.bar.as_ref().map(|b| b.height).unwrap_or(0.0) + 40.0 * g.scale;
        Some(draw::palette_layout(&g.fonts, g.scale, g.window.inner_size().width as f32, top, pal, self.palette_scroll))
    }

    fn run_palette_item(&mut self, item: Item) {
        self.palette = None;
        match item {
            Item::Action { action, .. } => self.do_action(action),
            Item::Layout(layout) => self.open_saved_layout(&layout),
            Item::Worktree(wt) => self.open_worktree(wt.path, wt.branch),
            Item::Snippet(sn) => {
                let mode = self.focused_pane().map(|p| *p.shared.lock().term.mode()).unwrap_or(TermMode::empty());
                if let Some(bytes) = input::command_bytes(self.focused_shell(), &sn.command, sn.run, mode) {
                    self.write_focused(bytes);
                } else {
                    self.paste_text(&sn.command);
                }
            },
            Item::Ssh(host) => {
                let cmd = host.command();
                let at_prompt = self.focused_pane().is_some_and(|p| {
                    let s = p.shared.lock();
                    s.at_prompt || !s.integration
                });
                if at_prompt {
                    let mut bytes = input::clear_command(self.focused_shell()).to_vec();
                    bytes.extend_from_slice(cmd.as_bytes());
                    bytes.push(b'\r');
                    self.write_focused(bytes);
                } else {
                    self.new_tab(None);
                    self.write_focused(format!("{cmd}\r").into_bytes());
                }
            },
            Item::Task(task) => {
                let ok = self.focused_pane().is_some_and(|p| {
                    let s = p.shared.lock();
                    s.at_prompt || !s.integration
                });
                if ok {
                    let mut bytes = input::clear_command(self.focused_shell()).to_vec();
                    bytes.extend_from_slice(task.command.as_bytes());
                    bytes.push(b'\r');
                    self.write_focused(bytes);
                } else {
                    self.clipboard.set(&task.command);
                    self.toast(i18n::t(S::CommandRunningCopied));
                }
            },
            Item::History(cmd) => {
                let ok = self.focused_pane().is_some_and(|p| {
                    let s = p.shared.lock();
                    s.at_prompt || !s.integration
                });
                let bytes = self.focused_pane().filter(|_| ok).and_then(|p| {
                    let mode = *p.shared.lock().term.mode();
                    input::command_bytes(&p.shell_name, &cmd, false, mode)
                });
                if let Some(bytes) = bytes {
                    self.write_focused(bytes);
                } else {
                    self.clipboard.set(&cmd);
                    self.toast(i18n::t(if ok { S::CommandCopied } else { S::CommandRunningCopied }));
                }
            },
        }
        self.redraw();
    }

    fn palette_key(&mut self, ev: &KeyEvent) {
        let Some(pal) = self.palette.as_mut() else { return };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => self.palette = None,
            Key::Named(NamedKey::Enter) => {
                if let Some(item) = pal.selected_item().cloned() {
                    self.run_palette_item(item);
                }
            },
            Key::Named(NamedKey::ArrowUp) => pal.move_selection(-1),
            Key::Named(NamedKey::ArrowDown) => pal.move_selection(1),
            Key::Named(NamedKey::PageUp) => pal.move_selection(-(draw::PALETTE_ROWS as i32)),
            Key::Named(NamedKey::PageDown) => pal.move_selection(draw::PALETTE_ROWS as i32),
            Key::Named(NamedKey::Backspace) => {
                pal.query.pop();
                pal.refilter();
            },
            _ => {
                if self.mods.super_key() || self.mods.control_key() {
                    let plain = ev.key_without_modifiers();
                    match plain.as_ref() {
                        Key::Character("p") if self.mods.super_key() => self.palette = None,
                        Key::Character("n") if self.mods.control_key() => pal.move_selection(1),
                        Key::Character("p") if self.mods.control_key() => pal.move_selection(-1),
                        _ => {},
                    }
                } else if let Some(t) = ev.text.as_deref() {
                    if !t.chars().any(|c| c.is_control()) {
                        pal.query.push_str(t);
                        pal.refilter();
                    }
                }
            },
        }
        if let Some(pal) = &self.palette {
            let rows = draw::PALETTE_ROWS;
            if pal.selected < self.palette_scroll {
                self.palette_scroll = pal.selected;
            } else if pal.selected >= self.palette_scroll + rows {
                self.palette_scroll = pal.selected + 1 - rows;
            }
        }
        self.redraw();
    }

    // ───────────────────────── History (↑) ─────────────────────────

    /// ↑ at the prompt: opens the history menu filtered by typed text. Returns false (letting
    /// the key reach the shell) if not at a prompt or if the command spans multiple lines.
    fn open_history(&mut self) -> bool {
        if !self.cfg.history_menu {
            return false;
        }
        let Some(pid) = self.focused_id() else { return false };
        let Some(p) = self.panes.get(&pid) else { return false };
        let (block, typed) = {
            let s = p.shared.lock();
            if !s.integration || !s.at_prompt || s.term.mode().contains(TermMode::ALT_SCREEN) {
                return false;
            }
            let Some(block) = s.blocks.back().map(|b| b.id) else { return false };
            (block, history::typed_text(&s))
        };
        // Before fish 4 what is typed is not known: its own ↑ already searches by it.
        if typed.is_none() && p.shell_name == "fish" {
            return false;
        }
        // In a multi-line command, ↑ moves up a line (handled by zsh).
        if typed.as_deref().is_some_and(|t| t.contains('\n')) {
            return false;
        }
        let entries = history::merge(
            history::read_file(p.shell_name == "fish"),
            history::session(self.panes.values()),
            history::LIMIT,
        );
        if entries.is_empty() {
            return false;
        }
        p.shared.lock().term.scroll_display(Scroll::Bottom);
        self.history = Some(HistoryMenu::new(pid, block, entries, typed.as_deref().unwrap_or("")));
        self.history_hover = None;
        self.redraw();
        true
    }

    /// Keeps the menu open while its pane is focused and the shell stays on the same prompt.
    /// Also syncs the filter with what the shell has drawn (typed, deleted, pasted…).
    fn check_history(&mut self) {
        let Some(h) = self.history.as_mut() else { return };
        let focused = self.tabs.get(self.active).map(|t| t.focused) == Some(h.pane);
        let overlays = self.palette.is_some() || self.prefs.is_some() || self.search.is_some();
        let typed = match self.panes.get(&h.pane) {
            Some(p) if focused && !overlays => {
                let s = p.shared.lock();
                let same_prompt = s.at_prompt && s.blocks.back().map(|b| b.id) == Some(h.block);
                (same_prompt && !s.term.mode().contains(TermMode::ALT_SCREEN)).then(|| history::typed_text(&s))
            },
            _ => None,
        };
        match typed {
            Some(Some(t)) if !t.contains('\n') => h.set_query(&t),
            Some(None) => {},
            _ => self.history = None,
        }
    }

    /// Key handling while the history menu is open. Navigation and selection stay here; other
    /// keys pass to the shell and update the filter on redraw. Returns true if consumed.
    fn history_key(&mut self, ev: &KeyEvent) -> bool {
        let m = self.mods;
        let plain = ev.key_without_modifiers();
        let ctrl = |c: &str| m.control_key() && !m.super_key() && plain.as_ref() == Key::Character(c);
        let Some(h) = self.history.as_mut() else { return false };
        let page = history::MAX_ROWS as i32;
        let consumed = match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.history = None;
                true
            },
            Key::Named(NamedKey::ArrowUp) => {
                h.move_by(-1);
                true
            },
            // Moving down past the newest item closes the menu, returning to what you were typing.
            Key::Named(NamedKey::ArrowDown) if h.at_newest() => {
                self.history = None;
                true
            },
            Key::Named(NamedKey::ArrowDown) => {
                h.move_by(1);
                true
            },
            Key::Named(NamedKey::PageUp) => {
                h.move_by(-page);
                true
            },
            Key::Named(NamedKey::PageDown) => {
                h.move_by(page);
                true
            },
            _ if ctrl("p") => {
                h.move_by(-1);
                true
            },
            _ if ctrl("n") => {
                h.move_by(1);
                true
            },
            // ↩ executes and ⇥ inserts for editing. With no matches, the key passes to the shell.
            Key::Named(key @ (NamedKey::Enter | NamedKey::Tab)) if !m.shift_key() => {
                let run = *key == NamedKey::Enter;
                match h.selected_cmd().map(str::to_string) {
                    Some(cmd) => {
                        self.accept_history(&cmd, run);
                        true
                    },
                    None => {
                        self.history = None;
                        false
                    },
                }
            },
            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Home | NamedKey::End) => {
                self.history = None;
                false
            },
            _ if m.control_key() || m.super_key() => {
                self.history = None;
                false
            },
            _ => false,
        };
        self.redraw();
        consumed
    }

    /// Writes the command into the prompt (replacing existing input) and executes it if `run`.
    fn accept_history(&mut self, cmd: &str, run: bool) {
        let Some(h) = self.history.take() else { return };
        let Some(p) = self.panes.get(&h.pane) else { return };
        let mode = *p.shared.lock().term.mode();
        match input::command_bytes(&p.shell_name, cmd, run, mode) {
            Some(bytes) => p.write(bytes),
            None => {
                self.clipboard.set(cmd);
                self.toast(i18n::t(S::CommandCopied));
            },
        }
        self.redraw();
    }

    // ───────────────────────── Keyboard ─────────────────────────

    fn on_key(&mut self, ev: KeyEvent) {
        if self.preedit.is_some() {
            return;
        }
        if ev.state == ElementState::Released {
            self.key_released(&ev);
            return;
        }
        if ev.logical_key == Key::Named(NamedKey::Escape) && self.finish_tab_drag(false) {
            return;
        }
        // Bare modifier keys do nothing (arrives before ModifiersChanged).
        if let Key::Named(
            NamedKey::Shift
            | NamedKey::Control
            | NamedKey::Alt
            | NamedKey::AltGraph
            | NamedKey::Super
            | NamedKey::Meta
            | NamedKey::Hyper
            | NamedKey::CapsLock
            | NamedKey::Fn
            | NamedKey::NumLock,
        ) = ev.logical_key
        {
            return;
        }
        if self.cfg.show_keys() {
            if let Some(cast) = crate::keycast::classify(&ev, self.mods) {
                self.cast_key(cast);
            }
        }
        // Typing dismisses the file preview (reappears on mouse move).
        if self.peek.clear() {
            self.redraw();
        }
        if let Some(ps) = self.project_search.as_mut() {
            let intent = ps.key(&ev, self.mods);
            self.handle_project_search_intent(intent);
            return;
        }
        if let Some(dlg) = self.input_dialog.as_mut() {
            let intent = dlg.key(&ev, self.mods);
            self.handle_input_intent(intent);
            return;
        }
        if let Some(menu) = self.context_menu.as_mut() {
            let intent = menu.key(&ev);
            self.handle_menu_intent(intent);
            return;
        }
        if let Some(dlg) = self.confirm.as_ref() {
            let intent = dlg.key(&ev);
            self.handle_confirm_intent(intent);
            return;
        }
        if self.prefs.is_some() {
            self.prefs_key(&ev);
            return;
        }
        if self.remote.card.is_some() {
            self.remote_card_key(&ev);
            return;
        }
        if self.update.whats_new.is_some() {
            self.whats_new_key(&ev);
            return;
        }
        if self.palette.is_some() {
            self.palette_key(&ev);
            return;
        }
        #[cfg(any(windows, target_os = "linux"))]
        if self.desktop_permission_key(&ev) {
            return;
        }
        if self.stats_key(&ev) {
            return;
        }
        if self.branches.is_some() && self.branch_key(&ev) {
            return;
        }
        if self.diff_key(&ev) || self.sidebar_key(&ev) {
            return;
        }
        self.check_history();
        if self.history.is_some() && self.history_key(&ev) {
            return;
        }
        if self.composer_pane().is_some() {
            match self.queue.key(&ev, self.mods) {
                crate::queue::Intent::None => {},
                _ => self.redraw(),
            }
            return;
        }
        if self.search.is_some() && !self.cmd_held() && self.search_key(&ev) {
            return;
        }
        if let Some(binding) = crate::keybindings::resolve(&self.cfg.keybindings, &ev, self.mods) {
            match binding {
                crate::keybindings::Binding::Action(a) => self.do_action(a),
                crate::keybindings::Binding::Focus(d) => self.focus_dir(d),
                crate::keybindings::Binding::Resize(d) => self.resize_focused(d),
                crate::keybindings::Binding::Copy => {
                    if !self.copy_selection() && self.focused_pane().is_some_and(|p| p.selected_block.is_some()) {
                        self.copy_block(true);
                    }
                },
                crate::keybindings::Binding::Paste => self.paste(),
                crate::keybindings::Binding::Unbind => {},
            }
            return;
        }
        if self.cmd_held() {
            if !self.sidebar_cmd(&ev) && !self.home_cmd(&ev) && !self.smart_cmd_key(&ev) && !self.web_cmd_key(&ev) {
                self.cmd_shortcut(&ev);
            }
            return;
        }
        let m = self.mods;
        if m.control_key() && ev.logical_key == Key::Named(NamedKey::Tab) {
            self.do_action(if m.shift_key() { Action::PrevTab } else { Action::NextTab });
            return;
        }
        // ⌥⇥: next card in the space (⌥⇧⇥ for previous).
        if m.alt_key() && ev.logical_key == Key::Named(NamedKey::Tab) {
            self.cycle_card(if m.shift_key() { -1 } else { 1 });
            return;
        }
        if self.home_key(&ev) || self.smart_key(&ev) || self.web_key(&ev) {
            return;
        }
        let Some(pid) = self.focused_id() else { return };
        let Some(pane) = self.panes.get_mut(&pid) else { return };
        let (mode, agent) = (*pane.shared.lock().term.mode(), pane.agent.is_some());

        if pane.selected_block.take().is_some() {
            self.redraw();
            if ev.logical_key == Key::Named(NamedKey::Escape) {
                return;
            }
        }

        // ↑ at the prompt: history menu.
        if ev.logical_key == Key::Named(NamedKey::ArrowUp) && m.is_empty() && self.open_history() {
            return;
        }

        if let Some(seq) = input::word_edit(&ev.logical_key, m, mode, agent) {
            self.write_focused(seq.to_vec());
            return;
        }

        let km = KeyMods::from(m, self.alt_is_meta());
        let plain = ev.key_without_modifiers();
        let kind = if ev.repeat { input::KeyEventKind::Repeat } else { input::KeyEventKind::Press };
        // Only what reached a program is later reported as released, and to that same program.
        self.keys_down.retain(|(key, _)| *key != ev.physical_key);
        if mode.contains(TermMode::REPORT_EVENT_TYPES) {
            self.keys_down.push((ev.physical_key, pid));
        }
        self.write_each(|mode| input::key_bytes_event(&ev.logical_key, &plain, ev.text.as_deref(), km, mode, kind));
    }

    /// Programs can ask for key releases (Kitty protocol). Unlike a press, it does not scroll.
    fn key_released(&mut self, ev: &KeyEvent) {
        let Some(i) = self.keys_down.iter().position(|(key, _)| *key == ev.physical_key) else { return };
        let (_, pid) = self.keys_down.swap_remove(i);
        let Some(pane) = self.panes.get(&pid) else { return };
        let mode = *pane.shared.lock().term.mode();
        let km = KeyMods::from(self.mods, self.alt_is_meta());
        let plain = ev.key_without_modifiers();
        let kind = input::KeyEventKind::Release;
        if let Some(bytes) = input::key_bytes_event(&ev.logical_key, &plain, None, km, mode, kind) {
            pane.write(bytes);
        }
    }

    /// Composed text: dead keys (`´` + `a`), IME candidates, system dictation. Follows the same
    /// order as `on_key`, so "á" always lands where "a" would.
    fn commit_text(&mut self, text: String) {
        self.preedit = None;
        if self.cfg.show_keys() {
            self.cast_key(crate::keycast::Cast::Text(text.clone()));
        }
        let consumed = self.overlay_text(&text)
            // The changes panel inserts it if editing; otherwise it discards it.
            || self.diff_text(&text)
            || self.sidebar_text(&text)
            || self.composer_text(&text)
            || self.search_text(&text)
            || self.home_text(&text)
            || self.web_text(&text);
        if !consumed {
            self.write_focused(text.into_bytes());
        }
    }

    /// Composed or pasted text while something is open over the panes. Returns true if consumed:
    /// without a field to type in, it is discarded instead of reaching the terminal underneath.
    fn overlay_text(&mut self, text: &str) -> bool {
        let text = &input::one_line(text);
        if let Some(ps) = self.project_search.as_mut() {
            ps.type_text(text);
            self.redraw();
            return true;
        }
        if let Some(dlg) = self.input_dialog.as_mut() {
            dlg.type_text(text);
            self.redraw();
            return true;
        }
        if self.context_menu.is_some() || self.confirm.is_some() {
            return true;
        }
        if let Some(p) = self.prefs.as_mut() {
            p.type_text(text);
        } else if self.remote.card.is_some() || self.update.whats_new.is_some() {
        } else if let Some(pal) = self.palette.as_mut() {
            pal.query.push_str(text);
            pal.refilter();
            self.palette_scroll = 0;
        } else if self.stats.is_some() && !self.sidebar.focused {
        } else if let Some(m) = self.branches.as_mut() {
            m.type_text(text);
        } else {
            return false;
        }
        self.redraw();
        true
    }

    /// Composed or pasted text for the terminal search box. Returns true if it is open.
    fn search_text(&mut self, text: &str) -> bool {
        let Some(s) = self.search.as_mut() else { return false };
        s.query.push_str(&input::one_line(text));
        self.update_search();
        true
    }

    fn cmd_shortcut(&mut self, ev: &KeyEvent) {
        if self.diff_cmd(ev) {
            return;
        }
        let shift = self.mods.shift_key();
        let alt = self.mods.alt_key();
        let ctrl = self.mods.control_key();
        if let Key::Named(n) = &ev.logical_key {
            match n {
                NamedKey::ArrowUp if ctrl => self.resize_focused(Dir::Up),
                NamedKey::ArrowDown if ctrl => self.resize_focused(Dir::Down),
                NamedKey::ArrowLeft if ctrl => self.resize_focused(Dir::Left),
                NamedKey::ArrowRight if ctrl => self.resize_focused(Dir::Right),
                NamedKey::ArrowUp if alt => self.focus_dir(Dir::Up),
                NamedKey::ArrowDown if alt => self.focus_dir(Dir::Down),
                NamedKey::ArrowLeft if alt => self.focus_dir(Dir::Left),
                NamedKey::ArrowRight if alt => self.focus_dir(Dir::Right),
                NamedKey::ArrowLeft if shift => self.do_action(Action::PrevTab),
                NamedKey::ArrowRight if shift => self.do_action(Action::NextTab),
                NamedKey::ArrowUp => self.do_action(Action::PrevBlock),
                NamedKey::ArrowDown => self.do_action(Action::NextBlock),
                NamedKey::ArrowLeft => self.write_focused(vec![0x01]),
                NamedKey::ArrowRight => self.write_focused(vec![0x05]),
                NamedKey::Backspace => self.write_focused(vec![0x15]),
                NamedKey::Enter if shift => self.do_action(Action::MaximizePane),
                NamedKey::Enter => self.do_action(Action::ToggleFullscreen),
                _ => {},
            }
            return;
        }
        let plain = ev.key_without_modifiers();
        let key = match plain.as_ref() {
            Key::Character(s) => s.to_lowercase(),
            _ => return,
        };
        let logical = match ev.logical_key.as_ref() {
            Key::Character(s) => s.to_string(),
            _ => String::new(),
        };
        match key.as_str() {
            "t" if shift => self.do_action(Action::NewSession),
            "t" => self.do_action(Action::NewSpace),
            "n" if alt && !ev.repeat => {
                self.respond_top_permission(false);
            },
            "n" if !alt => self.do_action(Action::NewWindow),
            "w" => self.do_action(if shift { Action::CloseTab } else { Action::ClosePane }),
            "z" if !shift => self.handle_menu(crate::menu::MenuAction::Undo),
            "d" if shift => self.do_action(Action::SplitDown),
            "d" if alt => self.do_action(Action::SplitRight),
            "d" => self.do_action(Action::NewTab),
            "c" if shift => self.copy_block(false),
            "c" => {
                if !self.copy_selection() && self.focused_pane().is_some_and(|p| p.selected_block.is_some()) {
                    self.copy_block(true);
                }
            },
            "o" if shift => self.copy_block(true),
            "v" => self.paste(),
            "f" if ctrl => self.do_action(Action::ToggleFullscreen),
            "f" if alt => self.do_action(Action::FloatPane),
            "f" if shift => self.do_action(Action::SearchAgents),
            "f" => self.find_here(),
            "g" if shift && self.search.is_none() => self.do_action(Action::SearchInFiles),
            "b" if shift && (alt || cfg!(not(target_os = "macos"))) => self.do_action(Action::ToggleBroadcast),
            "g" => self.search_step(if shift { Direction::Right } else { Direction::Left }),
            "k" => self.do_action(Action::Clear),
            "p" => self.open_palette(),
            "a" if shift => self.do_action(Action::Agents),
            "l" if shift => self.do_action(Action::Ports),
            "m" if shift => self.do_action(Action::Procs),
            "u" if shift => self.do_action(Action::Stats),
            "j" => self.do_action(Action::JumpAgent),
            "y" if alt && !ev.repeat => {
                self.respond_top_permission(true);
            },
            "a" => self.do_action(Action::SelectAll),
            "q" if shift => self.do_action(Action::QueuePrompt),
            "q" => self.do_action(Action::Quit),
            "," if alt => self.do_action(Action::OpenConfig),
            "," => self.do_action(Action::Preferences),
            "m" => {
                if let Some(g) = &self.gfx {
                    g.window.set_minimized(true);
                }
            },
            "=" | "+" => self.do_action(Action::ZoomIn),
            "-" => self.do_action(Action::ZoomOut),
            "0" if ctrl => self.do_action(Action::EqualizePanes),
            "0" => self.do_action(Action::ZoomReset),
            "[" | "{" => self.do_action(if shift { Action::PrevTab } else { Action::NextPane }),
            "]" | "}" => self.do_action(if shift { Action::NextTab } else { Action::NextPane }),
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() => {
                let n = (k.as_bytes()[0] - b'0') as usize;
                if let Some(t) = self.tabs.get(self.active) {
                    let mut ids = Vec::new();
                    t.root.panes(&mut ids);
                    let target = if n == 9 {
                        ids.last().copied()
                    } else if n >= 1 {
                        ids.get(n - 1).copied()
                    } else {
                        None
                    };
                    if let Some(id) = target {
                        if t.root.float(id).is_some_and(|f| f.pill) {
                            if let Some(f) = self.tabs.get_mut(self.active).and_then(|t| t.root.float_mut(id)) {
                                f.pill = false;
                            }
                            self.structure_changed();
                        }
                        self.focus_pane(id);
                    }
                }
            },
            _ => {
                if logical == "+" {
                    self.do_action(Action::ZoomIn);
                }
            },
        }
    }

    // ───────────────────────── Mouse ─────────────────────────

    /// Open pane under the mouse (folded panes only open on click: `folded_at`).
    fn pane_at(&self, x: f32, y: f32) -> Option<(usize, Rect)> {
        // Floating panes sit on top: return their body, or None if hitting their frame.
        if let Some((g, _)) = self.float_at(x, y) {
            return (!g.pill && g.body.contains(x, y)).then_some((g.id, g.body));
        }
        self.layout.panes.iter().find(|(id, r)| r.contains(x, y) && !self.layout.folded.contains(id)).copied()
    }

    /// Folded pane (vertical strip) under the mouse.
    fn folded_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.float_at(x, y).is_some() {
            return None;
        }
        self.layout.panes.iter().find(|(id, r)| r.contains(x, y) && self.layout.folded.contains(id)).map(|(id, _)| *id)
    }

    /// Grid cell under the mouse (clamped to grid bounds) and which side of the cell.
    fn grid_point(&self, pid: usize, rect: Rect, x: f32, y: f32) -> Option<(Point, Side)> {
        let g = self.gfx.as_ref()?;
        let pane = self.panes.get(&pid)?;
        let pad = self.cfg.grid_pad(g.scale);
        let (cw, ch) = (g.fonts.cell_w, g.fonts.cell_h);
        let ((ox, oy), offset) = {
            let s = pane.shared.lock();
            (draw::grid_origin(&s.term, rect, pad, ch), s.term.grid().display_offset() as i32)
        };
        let fx = ((x - ox) / cw).max(0.0);
        let fy = ((y - oy) / ch).max(0.0);
        let col = (fx.floor() as usize).min(pane.dims.cols.saturating_sub(1));
        let row = (fy.floor() as usize).min(pane.dims.rows.saturating_sub(1));
        let side = if fx.fract() < 0.5 { Side::Left } else { Side::Right };
        Some((Point::new(Line(row as i32 - offset), Column(col)), side))
    }

    fn mouse_report(&self, pid: usize, button: u8, pressed: bool, motion: bool, pt: Point) {
        let Some(p) = self.panes.get(&pid) else { return };
        let mode = *p.shared.lock().term.mode();
        let offset = p.shared.lock().term.grid().display_offset() as i32;
        let row = (pt.line.0 + offset).max(0) as usize;
        let col = pt.column.0;
        let mut b = button;
        if self.mods.shift_key() {
            b += 4;
        }
        if self.mods.alt_key() {
            b += 8;
        }
        if self.mods.control_key() {
            b += 16;
        }
        if motion {
            b += 32;
        }
        if mode.contains(TermMode::SGR_MOUSE) {
            let c = if pressed { 'M' } else { 'm' };
            p.write(format!("\x1b[<{b};{};{}{c}", col + 1, row + 1).into_bytes());
        } else {
            let b = if pressed { b } else { 3 + (b & !3) };
            if col + 33 > 255 || row + 33 > 255 {
                return;
            }
            p.write(vec![0x1b, b'[', b'M', 32 + b, 33 + col as u8, 33 + row as u8]);
        }
    }

    fn on_mouse_button(&mut self, state: ElementState, button: MouseButton) {
        let (x, y) = self.mouse.pos;
        let pressed = state == ElementState::Pressed;

        if !pressed && button == MouseButton::Left && self.finish_tab_drag(true) {
            return;
        }
        if button == MouseButton::Left && !pressed && self.mouse.divider.take().is_some() {
            self.mouse.left_down = false;
            self.on_mouse_move(x, y);
            return;
        }
        if button == MouseButton::Left && !pressed && self.sidebar_release() {
            return;
        }
        if button == MouseButton::Left && !pressed && self.web_pip_release() {
            self.on_mouse_move(x, y);
            return;
        }
        if !pressed && self.float_dragging() && self.float_mouse_button(state, button) {
            return;
        }

        // Access revocation stays reachable even when the QR card or palette is open.
        if pressed && button == MouseButton::Left && self.layout.bar.as_ref().is_some_and(|b| b.revoke.contains(x, y)) {
            self.palette = None;
            self.do_action(Action::RevokeRemote);
            return;
        }
        if let Some(ps) = self.project_search.as_mut() {
            if pressed && button == MouseButton::Left {
                let intent = ps.click(x, y);
                self.handle_project_search_intent(intent);
            }
            return;
        }
        if let Some(dlg) = self.input_dialog.as_ref() {
            if pressed && button == MouseButton::Left {
                let intent = dlg.click(x, y);
                self.handle_input_intent(intent);
            }
            return;
        }
        if let Some(menu) = self.context_menu.as_ref() {
            if pressed {
                let intent =
                    if button == MouseButton::Left { menu.click(x, y) } else { crate::contextmenu::Intent::Close };
                self.handle_menu_intent(intent);
            }
            return;
        }
        if let Some(dlg) = self.confirm.as_ref() {
            if pressed && button == MouseButton::Left {
                let intent = dlg.click(x, y);
                self.handle_confirm_intent(intent);
            }
            return;
        }
        if let Some(p) = self.prefs.as_mut() {
            if pressed && button == MouseButton::Left {
                let intent = p.click(x, y, &self.cfg);
                self.prefs_intent(intent);
            }
            return;
        }
        if self.remote.card.is_some() {
            if pressed && button == MouseButton::Left {
                self.remote_card_click(x, y);
            }
            return;
        }
        if self.update.whats_new.is_some() {
            if pressed && button == MouseButton::Left {
                self.whats_new_click(x, y);
            }
            return;
        }

        if self.palette.is_some() {
            if pressed && button == MouseButton::Left {
                let Some(lay) = self.palette_layout() else { return };
                if let Some(i) = lay.rows.iter().position(|r| r.contains(x, y)) {
                    let idx = self.palette_scroll + i;
                    if let Some(item) = self.palette.as_ref().and_then(|p| p.item(idx)).cloned() {
                        self.run_palette_item(item);
                    }
                } else if !lay.rect.contains(x, y) {
                    self.palette = None;
                }
                self.redraw();
            }
            return;
        }

        if self.stats_mouse_button(state, button) {
            return;
        }

        // Branch menu: clicking inside selects; clicking outside closes it.
        if pressed && self.branch_press(x, y, button == MouseButton::Left) {
            return;
        }

        // History menu: clicking a command inserts it; clicking outside closes it (and passes the click through).
        if pressed && self.history.is_some() {
            if let Some(d) = self.history_drawn.as_ref().filter(|d| d.rect.contains(x, y)) {
                let pos = d.rows.iter().find(|(_, r)| r.contains(x, y)).map(|(pos, _)| *pos);
                let cmd = pos.and_then(|p| self.history.as_ref()?.cmd_at(p).map(str::to_string));
                if let (MouseButton::Left, Some(cmd)) = (button, cmd) {
                    self.accept_history(&cmd, false);
                }
                return;
            }
            self.history = None;
            self.redraw();
        }

        if self.sidebar_mouse_button(state, button) || self.diff_mouse_button(state, button) {
            return;
        }

        // Search bar: ↑, ↓, and ×. The rest of the card absorbs clicks so they do not reach the terminal.
        if pressed && self.search_layout().is_some_and(|l| l.rect.contains(x, y)) {
            if button == MouseButton::Left {
                match self.search_button_at(x, y) {
                    Some(SearchButton::Case) => {
                        if let Some(s) = self.search.as_mut() {
                            s.opts.case = !s.opts.case;
                        }
                        self.update_search();
                    },
                    Some(SearchButton::WholeWord) => {
                        if let Some(s) = self.search.as_mut() {
                            s.opts.word = !s.opts.word;
                        }
                        self.update_search();
                    },
                    Some(SearchButton::Regex) => {
                        if let Some(s) = self.search.as_mut() {
                            s.opts.regex = !s.opts.regex;
                        }
                        self.update_search();
                    },
                    Some(SearchButton::Prev) => self.search_step(Direction::Left),
                    Some(SearchButton::Next) => self.search_step(Direction::Right),
                    Some(SearchButton::Close) => {
                        self.search = None;
                        self.redraw();
                    },
                    None => {},
                }
            }
            return;
        }

        // Tab bar
        let bar_h = self.layout.bar.as_ref().map(|b| b.height).unwrap_or(0.0);
        if y < bar_h && pressed {
            self.tab_bar_click(x, y, button);
            return;
        }

        // Agent notices: sit above everything else (including dividers).
        if self.notice_click(state, button) {
            return;
        }
        // `agent-browser` PiP viewer: floats above panes and dividers.
        if self.web_pip_mouse_button(state, button) {
            return;
        }
        if pressed {
            self.web_pip_unfocus();
        }
        // Floating panes (frame/buttons/edges), visible pane controls, and ⌘+drag.
        if pressed
            && self.palette.is_none()
            && self.prefs.is_none()
            && self.stats.is_none()
            && !self.diff_covers()
            && self.float_mouse_button(state, button)
        {
            return;
        }
        if self.home_mouse_button(state, button) {
            return;
        }
        if state == ElementState::Pressed && button == MouseButton::Left {
            if let Some(intent) = self.queue.click(self.mouse.pos.0, self.mouse.pos.1) {
                match intent {
                    crate::queue::Intent::Focus(id) => self.focus_composer(id),
                    _ => self.redraw(),
                }
                return;
            }
        }

        if button == MouseButton::Left && !pressed {
            self.mouse.left_down = false;
        }

        // Divider between panes: drag to resize, double-click to equalize.
        if pressed && button == MouseButton::Left {
            if let Some(d) = self.divider_at(x, y) {
                let now = Instant::now();
                let double = self
                    .mouse
                    .last_divider_click
                    .is_some_and(|(t, i)| i == d.index && now.duration_since(t) < Duration::from_millis(400));
                if double {
                    self.mouse.last_divider_click = None;
                    if self.tabs.get_mut(self.active).is_some_and(|t| t.root.equalize_split(d.index)) {
                        self.relayout();
                        self.redraw();
                    }
                } else {
                    self.mouse.last_divider_click = Some((now, d.index));
                    let grab = if d.horizontal { x - d.rect.x } else { y - d.rect.y };
                    self.mouse.divider = Some((d.index, grab));
                    self.mouse.left_down = true;
                }
                return;
            }
        }

        // Folded pane strip: clicking unfolds and focuses it.
        if pressed {
            if let Some(id) = self.folded_at(x, y) {
                if button == MouseButton::Left {
                    self.focus_pane(id);
                }
                return;
            }
        }

        // Smart panels (after dividers so their edge can also be grabbed from inside).
        if self.smart_mouse_button(state, button) || self.web_mouse_button(state, button) {
            return;
        }

        let Some((pid, rect)) = (if pressed {
            self.pane_at(x, y)
        } else {
            self.mouse
                .selecting
                .or(self.mouse.reporting.map(|r| r.0))
                .and_then(|id| self.layout.rect_of(id).map(|r| (id, r)))
        }) else {
            return;
        };
        let Some((pt, side)) = self.grid_point(pid, rect, x, y) else { return };
        let mode = self.panes.get(&pid).map(|p| *p.shared.lock().term.mode()).unwrap_or(TermMode::empty());
        // Programs using mouse reporting capture plain clicks: there ⌘+click opens code in
        // midterm (like plain click outside) and ⌘⌥+click opens with the file's default app.
        let tui = mode.intersects(TermMode::MOUSE_MODE);
        let reporting = tui && !self.mods.shift_key();
        let code = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            _ => return,
        };

        if pressed {
            if Some(pid) != self.focused_id() {
                self.focus_pane(pid);
            }
            if button == MouseButton::Right && !reporting {
                self.open_pane_context_menu(pid, x, y);
                return;
            }
            if button == MouseButton::Left && self.cmd_held() {
                let link = self.hovered_link.as_ref().filter(|(p, _)| *p == pid).map(|(_, l)| l.uri.clone());
                if let Some(uri) = link {
                    // The target is chosen by the hyperlink emitter, while the text may say
                    // something else: only web URLs go to the OS. A `file://` (`ls --hyperlink`)
                    // path opens with its app (unless executable: see `peek::launches`);
                    // other schemes (`smb:`, `vscode:`…) are ignored.
                    if crate::urls::safe_to_open(&uri) {
                        platform::open(&uri);
                    } else if let Some((path, line)) = crate::peek::file_url(&uri).filter(|(p, _)| p.exists()) {
                        if tui && !self.mods.alt_key() {
                            self.open_path(pid, &path, line);
                        } else {
                            crate::peek::reveal(&path, true);
                        }
                    }
                    return;
                }
                if let Some((path, line)) = self.peek.on(pid).map(|h| (h.hit.path.clone(), h.hit.line_no)) {
                    self.peek.clear();
                    if tui && !self.mods.alt_key() {
                        self.open_path(pid, &path, line);
                    } else {
                        crate::peek::reveal(&path, self.mods.alt_key());
                    }
                    self.redraw();
                    return;
                }
            }
            let path = button == MouseButton::Left && !reporting && !self.cmd_held();
            self.mouse.path_click = if path { self.clickable_path(pid, pt) } else { None };
            // Output URL: its buttons act immediately; the URL itself opens on release without dragging.
            self.mouse.url_click = None;
            if path {
                if let Some(h) = self.url_hit(pid, rect, x, y, self.url_hover.as_ref()) {
                    if let Some((b, _)) = h.button {
                        self.open_url(&h.url.uri, b);
                        return;
                    }
                    self.mouse.url_click = Some(h.url.uri);
                }
            }
            if self.peek.clear() {
                self.redraw();
            }
            // Clicking the prompt branch chip opens the branch menu; the changes chip opens the diff panel.
            if button == MouseButton::Left && !reporting && !self.cmd_held() {
                if let Some(chip) = self.git_chip_hit(pid, rect, x, y) {
                    if chip.branch {
                        self.open_branches(pid, chip);
                    } else {
                        self.open_diff();
                    }
                    return;
                }
            }
            if reporting {
                self.mouse.reporting = Some((pid, code));
                self.mouse.last_report = Some((pt.line.0, pt.column.0));
                self.mouse_report(pid, code, true, false, pt);
                return;
            }
            if button != MouseButton::Left {
                return;
            }
            self.mouse.left_down = true;
            self.mouse.press_pos = (x, y);

            // Clicking in the left margin selects the command block.
            let pad = self.gfx.as_ref().map_or(0.0, |g| self.cfg.grid_pad(g.scale));
            if x < rect.x + pad && pad > 0.0 {
                if let Some(p) = self.panes.get_mut(&pid) {
                    let s = p.shared.lock();
                    let id = blocks::row_mark(&s.term, pt.line)
                        .or_else(|| blocks::mark_above_cached(&s.term, pt.line.0, 5000, &s.above_hint, false));
                    let started = id.and_then(|id| s.block(id)).is_some_and(|b| b.started.is_some());
                    drop(s);
                    p.selected_block = if started { id } else { None };
                }
                self.redraw();
                return;
            }

            let now = Instant::now();
            let count = match self.mouse.last_click {
                Some((t, p, l, c))
                    if p == pid
                        && now.duration_since(t) < Duration::from_millis(400)
                        && l == pt.line.0
                        && c.abs_diff(pt.column.0) <= 1 =>
                {
                    self.mouse.click_count % 3 + 1
                },
                _ => 1,
            };
            self.mouse.click_count = count;
            self.mouse.last_click = Some((now, pid, pt.line.0, pt.column.0));
            let ty = match count {
                2 => SelectionType::Semantic,
                3 => SelectionType::Lines,
                _ => SelectionType::Simple,
            };
            if let Some(p) = self.panes.get_mut(&pid) {
                p.selected_block = None;
                let mut s = p.shared.lock();
                if self.mods.shift_key() && s.term.selection.is_some() {
                    if let Some(sel) = s.term.selection.as_mut() {
                        sel.update(pt, side);
                    }
                } else {
                    s.term.selection = Some(Selection::new(ty, pt, side));
                }
            }
            self.mouse.selecting = Some(pid);
            self.mouse.moved = count > 1 || self.mods.shift_key();
            self.redraw();
        } else {
            if let Some((rpid, code)) = self.mouse.reporting.take() {
                self.mouse_report(rpid, code, false, false, pt);
                return;
            }
            if button != MouseButton::Left {
                return;
            }
            let path = self.mouse.path_click.take();
            let url = self.mouse.url_click.take();
            if let Some(spid) = self.mouse.selecting.take() {
                if !self.mouse.moved {
                    if let Some(p) = self.panes.get(&spid) {
                        p.shared.lock().term.selection = None;
                    }
                    let single = self.mouse.click_count == 1;
                    match (path.filter(|_| single), url.filter(|_| single)) {
                        (Some((path, line)), _) => self.open_path(spid, &path, line),
                        (None, Some(uri)) => self.open_url(&uri, crate::urls::Button::Outside),
                        (None, None) => self.click_move_cursor(spid, pt),
                    }
                } else if self.cfg.copy_on_select {
                    self.copy_selection();
                }
                self.redraw();
            }
        }
    }

    /// Underlined path under `pt` that opens on click. Excludes text currently being typed
    /// at the prompt, where clicking moves the cursor instead.
    fn clickable_path(&self, pid: usize, pt: Point) -> Option<(PathBuf, Option<usize>)> {
        let h = self.peek.on(pid)?;
        let runs = &h.hit.runs;
        if !runs.iter().any(|r| r.line == pt.line.0 && (r.start..=r.end).contains(&pt.column.0)) {
            return None;
        }
        let s = self.panes.get(&pid)?.shared.lock();
        let cursor = s.term.grid().cursor.point.line.0;
        let current = s.blocks.back().map(|b| b.id).filter(|_| s.at_prompt);
        let typing = (s.at_prompt || !s.integration)
            && runs.iter().any(|r| {
                r.line == cursor || current.is_some_and(|id| blocks::row_mark(&s.term, Line(r.line)) == Some(id))
            });
        (!typing).then(|| (h.hit.path.clone(), h.hit.line_no))
    }

    /// Handles clicking a path in terminal output. Directories `cd` when the shell is ready;
    /// code and text files open in the window's viewer.
    fn open_path(&mut self, pid: usize, path: &std::path::Path, line: Option<usize>) {
        let Some(p) = self.panes.get(&pid) else { return };
        if path.is_dir() {
            let ready = p.shared.lock().ready();
            if ready {
                #[cfg(unix)]
                let Some(cmd) = crate::peek::cd_command(path, p.cwd().as_deref()) else {
                    return;
                };
                #[cfg(windows)]
                let Some(cmd) = crate::pane::windows::cd_command(&p.shell_name, path, p.cwd().as_deref()) else {
                    return;
                };
                p.shared.lock().term.scroll_display(Scroll::Bottom);
                let mut bytes = input::clear_command(&p.shell_name).to_vec();
                bytes.extend_from_slice(cmd.as_bytes());
                bytes.push(b'\r');
                p.write(bytes);
                return;
            }
        } else if crate::source::supported(path) && path.is_file() {
            self.open_source(pid, path.to_owned(), line);
            return;
        }
        crate::peek::reveal(path, true);
    }

    /// Clicking on the command line moves the shell cursor there (as in Warp).
    fn click_move_cursor(&self, pid: usize, pt: Point) {
        let Some(p) = self.panes.get(&pid) else { return };
        let s = p.shared.lock();
        let mode = *s.term.mode();
        if !s.integration || !s.at_prompt || mode.contains(TermMode::ALT_SCREEN) || s.term.grid().display_offset() != 0
        {
            return;
        }
        let cur = s.term.grid().cursor.point;
        let Some(current) = s.blocks.back().map(|b| b.id) else { return };
        if blocks::row_mark(&s.term, pt.line) != Some(current) && pt.line != cur.line {
            return;
        }
        let cols = s.term.columns() as i64;
        let mut delta = (pt.line.0 - cur.line.0) as i64 * cols + (pt.column.0 as i64 - cur.column.0 as i64);
        if delta > 0 {
            // Moving right, stop at the end of typed input: beyond that are blanks or zsh
            // autosuggestions, and pressing → at the end of the line would accept them.
            let grid = s.term.grid();
            let bottom = s.term.bottommost_line();
            let mut end = 0;
            for i in 0..(delta + 4 * cols).min(8000) {
                let n = cur.column.0 as i64 + i;
                let p = Point::new(Line(cur.line.0 + (n / cols) as i32), Column((n % cols) as usize));
                if p.line > bottom {
                    break;
                }
                let cell = &grid[p];
                if cell.fg == crate::draw::GHOST {
                    break;
                }
                if cell.c != ' ' || cell.flags.contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER) {
                    end = i + 1;
                }
            }
            delta = delta.min(end);
        }
        if delta == 0 || delta.abs() > 4000 {
            return;
        }
        let app = mode.contains(TermMode::APP_CURSOR);
        let seq: &[u8] = match (delta > 0, app) {
            (true, false) => b"\x1b[C",
            (true, true) => b"\x1bOC",
            (false, false) => b"\x1b[D",
            (false, true) => b"\x1bOD",
        };
        drop(s);
        p.write(seq.repeat(delta.unsigned_abs() as usize));
    }

    fn tab_bar_click(&mut self, x: f32, y: f32, button: MouseButton) {
        let Some(bar) = &self.layout.bar else { return };
        // Smart panel buttons in the top right.
        let tools = [
            (bar.agents, crate::smart::Kind::Agents),
            (bar.ports, crate::smart::Kind::Ports),
            (bar.procs, crate::smart::Kind::Procs),
        ];
        if let Some((_, kind)) = tools.iter().find(|(r, _)| r.contains(x, y)) {
            if button == MouseButton::Left {
                self.toggle_smart(*kind);
            }
            return;
        }
        if bar.stats.contains(x, y) {
            if button == MouseButton::Left {
                self.toggle_stats();
            }
            return;
        }
        if bar.remote.contains(x, y) {
            if button == MouseButton::Left {
                self.open_remote_card();
            }
            return;
        }
        if bar.update.w > 0.0 && bar.update.contains(x, y) {
            if button == MouseButton::Left && self.update.clickable() {
                self.activate_app_update();
            }
            return;
        }
        if let Some(hit) = bar.tabs.iter().find(|h| h.rect.contains(x, y)) {
            let i = hit.index;
            let close_hit = hit.close.contains(x, y);
            if (button == MouseButton::Middle && self.tabs.len() > 1) || (button == MouseButton::Left && close_hit) {
                self.ask_close_tab(i);
            } else if button == MouseButton::Right {
                self.select_tab(i);
                self.open_tab_context_menu(i, x, y);
            } else if button == MouseButton::Left {
                let now = Instant::now();
                let dbl = self
                    .mouse
                    .last_tab_click
                    .is_some_and(|(t, idx)| idx == i && now.duration_since(t) < Duration::from_millis(380));
                self.mouse.last_tab_click = if dbl { None } else { Some((now, i)) };
                if dbl {
                    self.select_tab(i);
                    if let Some(uid) = self.tabs.get(i).map(|t| t.uid) {
                        self.prompt_rename_space(uid);
                    }
                    return;
                }
                let pill = hit.pill;
                let draggable = bar.tabs.len() > 1;
                self.select_tab(i);
                if let Some(t) = self.tabs.get(i).filter(|_| draggable) {
                    self.space_motion.press(t.uid, x, pill);
                }
            }
            return;
        }
        if bar.new_space.w > 0.0 && bar.new_space.contains(x, y) && button == MouseButton::Left {
            self.new_space(None);
            return;
        }
        if button == MouseButton::Left {
            self.titlebar_press();
        }
    }

    /// Clicking the window title bar (outside tabs and buttons): drags the window or, on
    /// double-click, performs the macOS action (zoom or minimize).
    fn titlebar_press(&mut self) {
        let now = Instant::now();
        let double = self.mouse.last_bar_click.is_some_and(|t| now.duration_since(t) < Duration::from_millis(400));
        // Reset after a double-click so a triple-click does not undo the zoom.
        self.mouse.last_bar_click = if double { None } else { Some(now) };
        if let Some(g) = &self.gfx {
            if double {
                windows::titlebar_double_click(&g.window);
            } else {
                let _ = g.window.drag_window();
            }
        }
    }

    fn set_cursor_icon(&mut self, icon: CursorIcon) {
        if self.mouse.icon != icon {
            self.mouse.icon = icon;
            if let Some(g) = &self.gfx {
                g.window.set_cursor(icon);
            }
        }
    }

    /// Updates the hovered path for file preview. `fresh`: re-check even if the mouse stayed
    /// on the same cell (pane content changed).
    fn update_peek(&mut self, x: f32, y: f32, fresh: bool) {
        let changed = match self.peek_hit(x, y, fresh) {
            Some((pid, hit)) => self.peek.set(pid, Some(hit), (x, y)),
            None => self.peek.clear(),
        };
        if changed {
            self.redraw();
        }
    }

    fn peek_hit(&self, x: f32, y: f32, fresh: bool) -> Option<(usize, crate::peek::PathHit)> {
        let busy = self.mouse.left_down
            || self.mouse.selecting.is_some()
            || self.mouse.reporting.is_some()
            || self.mouse.divider.is_some();
        if !self.cfg.file_preview || busy || self.prefs.is_some() || self.palette.is_some() || self.diff_covers() {
            return None;
        }
        let bar_h = self.layout.bar.as_ref().map(|b| b.height).unwrap_or(0.0);
        if y < bar_h || self.divider_at(x, y).is_some() {
            return None;
        }
        if self.history.is_some() && self.history_drawn.as_ref().is_some_and(|d| d.rect.contains(x, y)) {
            return None;
        }
        if self.web_pip_contains(x, y) {
            return None;
        }
        let (pid, rect) = self.pane_at(x, y)?;
        let g = self.gfx.as_ref()?;
        let p = self.panes.get(&pid)?;
        // Only over text, not the pane margin. Do everything under a single lock and avoid
        // touching the disk while holding the terminal lock.
        let pad = self.cfg.grid_pad(g.scale);
        let (cw, ch) = (g.fonts.cell_w, g.fonts.cell_h);
        let (extract, command) = {
            let s = p.shared.lock();
            // Programs using mouse reporting handle plain hover: require ⌘ for paths.
            if s.term.mode().intersects(TermMode::MOUSE_MODE) && !self.cmd_held() {
                return None;
            }
            let (ox, oy) = draw::grid_origin(&s.term, rect, pad, ch);
            let (gw, gh) = (p.dims.cols as f32 * cw, p.dims.rows as f32 * ch);
            if x < ox || y < oy || x >= ox + gw || y >= oy + gh {
                return None;
            }
            let col = ((x - ox) / cw).floor().clamp(0.0, (p.dims.cols - 1) as f32) as usize;
            let row = ((y - oy) / ch).floor().clamp(0.0, (p.dims.rows - 1) as f32) as i32;
            let pt = Point::new(Line(row - s.term.grid().display_offset() as i32), Column(col));
            if let Some(h) = self.peek.on(pid).filter(|_| !fresh) {
                let on = h.hit.runs.iter().any(|r| r.line == pt.line.0 && (r.start..=r.end).contains(&pt.column.0));
                if on {
                    return Some((pid, h.hit.clone()));
                }
            }
            let extract = crate::peek::extract_line(&s.term, pt)?;
            let block = blocks::row_mark(&s.term, pt.line)
                .or_else(|| blocks::mark_above_cached(&s.term, pt.line.0, 3000, &s.above_hint, false));
            let command = block.and_then(|id| s.block(id)).and_then(|b| b.command.clone());
            (extract, command)
        };
        // Does it exist? A path on a stalled network mount must not block the window on hover.
        static DISK: crate::aside::Aside = crate::aside::Aside::new("peek-stat");
        let cwd = p.cwd();
        let hit = DISK.ask(Duration::from_millis(50), move || {
            let bases = crate::peek::bases(cwd, command.as_deref());
            crate::peek::path_from_extract(extract, &bases)
        });
        hit.flatten().map(|hit| (pid, hit))
    }

    /// Maximum Quick Look thumbnail dimensions, in pixels.
    fn peek_thumb(&self) -> (u32, u32) {
        let s = self.gfx.as_ref().map_or(2.0, |g| g.scale);
        ((360.0 * s) as u32, (260.0 * s) as u32)
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        // The hovered prompt chip stays highlighted only if hit again on this move.
        let chip = self.hovered_chip.take();
        let url = self.url_hover.take();
        self.track_mouse(x, y, url.as_ref());
        if self.hovered_chip != chip || self.url_hover != url {
            self.redraw();
        }
    }

    /// `prev_url`: previously hovered URL (`url_hover` was cleared and only persists if hit
    /// again on this move).
    fn track_mouse(&mut self, x: f32, y: f32, prev_url: Option<&crate::urls::Hover>) {
        let prev_tools = self.show_top_tools();
        self.mouse.pos = (x, y);
        self.mouse.outside = false;
        if self.space_motion.drag_to(x, self.gfx.as_ref().map_or(1.0, |g| g.scale)) {
            self.set_cursor_icon(CursorIcon::Grabbing);
            self.redraw();
            return;
        }
        if self.show_top_tools() != prev_tools {
            self.relayout();
            self.redraw();
        }
        if let Some(ps) = self.project_search.as_mut() {
            let changed = ps.mouse_move(x, y);
            let over = ps.hover.is_some();
            if changed {
                self.redraw();
            }
            self.set_cursor_icon(if over { CursorIcon::Pointer } else { CursorIcon::Default });
            return;
        }
        if let Some(dlg) = self.input_dialog.as_mut() {
            let changed = dlg.mouse_move(x, y);
            let over = dlg.hover.is_some();
            if changed {
                self.redraw();
            }
            self.set_cursor_icon(if over { CursorIcon::Pointer } else { CursorIcon::Default });
            return;
        }
        if let Some(menu) = self.context_menu.as_mut() {
            let changed = menu.mouse_move(x, y);
            let over = menu.hovered();
            if changed {
                self.redraw();
            }
            self.set_cursor_icon(if over { CursorIcon::Pointer } else { CursorIcon::Default });
            return;
        }
        if let Some(dlg) = self.confirm.as_mut() {
            let changed = dlg.mouse_move(x, y);
            let over = dlg.hover.is_some();
            if changed {
                self.redraw();
            }
            self.set_cursor_icon(if over { CursorIcon::Pointer } else { CursorIcon::Default });
            return;
        }
        if self.web_pip_interacting() && self.web_pip_mouse_move(x, y) {
            return;
        }
        if self.float_dragging() {
            self.float_drag_move(x, y);
            return;
        }
        if self.sidebar_mouse_move(x, y) || self.home_mouse_move(x, y) {
            if self.peek.clear() {
                self.redraw();
            }
            return;
        }
        if self.stats_mouse_move(x, y) {
            return;
        }
        self.update_peek(x, y, false);
        if self.diff_mouse_move(x, y) {
            return;
        }

        if self.mouse.divider.is_some() {
            self.drag_divider(x, y);
            return;
        }

        if let Some((pid, code)) = self.mouse.reporting {
            if let Some(rect) = self.layout.rect_of(pid) {
                if let Some((pt, _)) = self.grid_point(pid, rect, x, y) {
                    let mode = self.panes.get(&pid).map(|p| *p.shared.lock().term.mode()).unwrap_or(TermMode::empty());
                    let cell = (pt.line.0, pt.column.0);
                    if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
                        && self.mouse.last_report != Some(cell)
                    {
                        self.mouse.last_report = Some(cell);
                        self.mouse_report(pid, code, true, true, pt);
                    }
                }
            }
            return;
        }

        if let (Some(pid), true) = (self.mouse.selecting, self.mouse.left_down) {
            let Some(rect) = self.layout.rect_of(pid) else { return };
            let scale = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0);
            let (px, py) = self.mouse.press_pos;
            if (x - px).abs() > 3.0 * scale || (y - py).abs() > 3.0 * scale {
                self.mouse.moved = true;
            }
            if self.mouse.moved {
                // Auto-scroll when dragging past the pane edge.
                if let Some(p) = self.panes.get(&pid) {
                    let mut s = p.shared.lock();
                    if y < rect.y {
                        s.term.scroll_display(Scroll::Delta(1));
                    } else if y > rect.y + rect.h {
                        s.term.scroll_display(Scroll::Delta(-1));
                    }
                }
                if y < rect.y || y > rect.y + rect.h {
                    if let Some(p) = self.panes.get_mut(&pid) {
                        p.scrolled();
                    }
                }
                if let Some((pt, side)) = self.grid_point(pid, rect, x, y) {
                    if let Some(p) = self.panes.get(&pid) {
                        if let Some(sel) = p.shared.lock().term.selection.as_mut() {
                            sel.update(pt, side);
                        }
                    }
                }
                self.redraw();
            }
            return;
        }

        let bar_h = self.layout.bar.as_ref().map(|b| b.height).unwrap_or(0.0);
        if self.layout.bar.as_ref().is_some_and(|b| b.revoke.contains(x, y)) {
            self.set_cursor_icon(CursorIcon::Pointer);
            self.redraw();
            return;
        }
        if self.remote.card.is_some() {
            self.remote_card_hover(x, y);
            return;
        }
        if self.update.whats_new.is_some() {
            self.whats_new_hover(x, y);
            return;
        }
        if self.prefs.is_some() {
            self.set_cursor_icon(CursorIcon::Default);
            if self.hovered_block.take().is_some() || self.hovered_divider.take().is_some() {
                self.redraw();
            }
            return;
        }
        // Palette open: covers everything else. Highlight hovered row and show pointer cursor.
        if self.palette.is_some() {
            let row = self.palette_layout().and_then(|lay| lay.rows.iter().position(|r| r.contains(x, y)));
            self.set_cursor_icon(if row.is_some() { CursorIcon::Pointer } else { CursorIcon::Default });
            let cleared = self.hovered_block.take().is_some()
                | self.hovered_link.take().is_some()
                | self.hovered_divider.take().is_some()
                | self.mouse.folded.take().is_some();
            if row != self.palette_hover || cleared {
                self.palette_hover = row;
                self.redraw();
            }
            return;
        }
        if self.branch_mouse_move(x, y) {
            return;
        }
        let over_history = self.history.as_ref().and(self.history_drawn.as_ref()).filter(|d| d.rect.contains(x, y));
        let row = over_history.and_then(|d| d.rows.iter().position(|(_, r)| r.contains(x, y)));
        if row != self.history_hover {
            self.history_hover = row;
            self.redraw();
        }
        if over_history.is_some() {
            self.set_cursor_icon(if row.is_some() { CursorIcon::Pointer } else { CursorIcon::Default });
            if self.hovered_block.take().is_some() || self.hovered_divider.take().is_some() {
                self.redraw();
            }
            return;
        }
        if self.web_pip_mouse_move(x, y) {
            return;
        }
        if self.palette.is_none() && self.float_hover_move(x, y) {
            return;
        }
        let over = if y < bar_h || self.palette.is_some() { None } else { self.divider_at(x, y) };
        if over.map(|d| d.index) != self.hovered_divider {
            self.hovered_divider = over.map(|d| d.index);
            self.redraw();
        }
        if let Some(d) = over {
            self.set_cursor_icon(if d.horizontal { CursorIcon::ColResize } else { CursorIcon::RowResize });
            if self.hovered_block.take().is_some() {
                self.redraw();
            }
            return;
        }

        if y < bar_h {
            let icon = self.layout.bar.as_ref().map_or(CursorIcon::Default, |b| {
                if let Some(h) = b.tabs.iter().find(|h| h.rect.contains(x, y)) {
                    return if b.tabs.len() > 1 && !h.close.contains(x, y) {
                        CursorIcon::Grab
                    } else {
                        CursorIcon::Pointer
                    };
                }
                if [b.new_space, b.agents, b.ports, b.procs, b.stats, b.remote, b.revoke]
                    .iter()
                    .any(|r| r.contains(x, y))
                    || (b.update.contains(x, y) && self.update.clickable())
                {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                }
            });
            self.set_cursor_icon(icon);
            self.hovered_block = None;
            self.redraw();
            return;
        }

        if self.palette.is_none() && (self.smart_mouse_move(x, y) || self.web_mouse_move(x, y)) {
            return;
        }

        // Over the search bar, handle its buttons; nothing passes through to the terminal.
        if self.search_layout().is_some_and(|l| l.rect.contains(x, y)) {
            let b = self.search_button_at(x, y);
            self.set_search_hover(b);
            self.set_cursor_icon(if b.is_some() { CursorIcon::Pointer } else { CursorIcon::Default });
            if self.hovered_block.take().is_some() | self.hovered_link.take().is_some() {
                self.redraw();
            }
            return;
        }
        self.set_search_hover(None);

        let fold = self.folded_at(x, y).filter(|_| self.palette.is_none());
        if fold != self.mouse.folded {
            self.mouse.folded = fold;
            self.redraw();
        }
        if fold.is_some() {
            self.set_cursor_icon(CursorIcon::Pointer);
            if self.hovered_block.take().is_some() | self.hovered_link.take().is_some() {
                self.redraw();
            }
            return;
        }

        let Some((pid, rect)) = self.pane_at(x, y) else { return };
        let Some((pt, _)) = self.grid_point(pid, rect, x, y) else { return };
        let Some(p) = self.panes.get(&pid) else { return };
        let (block, link, mode) = {
            let s = p.shared.lock();
            let mode = *s.term.mode();
            let block = if s.integration && !mode.contains(TermMode::ALT_SCREEN) {
                let below_cursor = pt.line > s.term.grid().cursor.point.line;
                if below_cursor {
                    None
                } else {
                    blocks::row_mark(&s.term, pt.line)
                        .or_else(|| blocks::mark_above_cached(&s.term, pt.line.0, 3000, &s.above_hint, false))
                }
            } else {
                None
            };
            let link = if self.cmd_held() { blocks::link_at(&s.term, pt) } else { None };
            (block, link, mode)
        };
        let new_block = block.map(|b| (pid, b));
        let new_link = link.map(|l| (pid, l));
        if new_block != self.hovered_block || new_link != self.hovered_link {
            self.hovered_block = new_block;
            self.hovered_link = new_link;
            self.redraw();
        }
        let over_path = (self.cmd_held() && self.peek.on(pid).is_some()) || self.clickable_path(pid, pt).is_some();
        // Same condition as clicking: no ⌘ and no mouse-reporting program.
        let chip =
            self.git_chip_hit(pid, rect, x, y).filter(|_| !self.cmd_held() && !mode.intersects(TermMode::MOUSE_MODE));
        self.hovered_chip = chip.map(|c| (pid, c.link));
        // Output URLs: no ⌘ (which uses normal hyperlink handling) and no mouse-reporting program.
        self.url_hover = if self.cmd_held() || mode.intersects(TermMode::MOUSE_MODE) || self.hovered_chip.is_some() {
            None
        } else {
            self.url_hit(pid, rect, x, y, prev_url)
        };
        let over_url = self.url_hover.is_some();
        let icon = if self.hovered_link.is_some() || over_path || self.hovered_chip.is_some() || over_url {
            CursorIcon::Pointer
        } else if mode.intersects(TermMode::MOUSE_MODE) {
            CursorIcon::Default
        } else {
            CursorIcon::Text
        };
        self.set_cursor_icon(icon);
        if mode.contains(TermMode::MOUSE_MOTION) && !self.mouse.left_down {
            let cell = (pt.line.0, pt.column.0);
            if self.mouse.last_report != Some(cell) {
                self.mouse.last_report = Some(cell);
                self.mouse_report(pid, 3, true, true, pt);
            }
        }
    }

    fn on_scroll(&mut self, delta: MouseScrollDelta) {
        // The highlighted chip would scroll away with the text: clear it until the mouse moves.
        if self.peek.clear() | self.hovered_chip.take().is_some() | self.url_hover.take().is_some() {
            self.redraw();
        }
        if let Some(ps) = self.project_search.as_mut() {
            let step = match delta {
                MouseScrollDelta::LineDelta(_, dy) => {
                    if dy > 0.0 {
                        -1
                    } else {
                        1
                    }
                },
                MouseScrollDelta::PixelDelta(pos) => {
                    if pos.y > 0.0 {
                        -1
                    } else {
                        1
                    }
                },
            };
            ps.scroll_by(step);
            self.redraw();
            return;
        }
        if self.confirm.is_some() || self.context_menu.is_some() || self.input_dialog.is_some() {
            return;
        }
        if let Some(p) = self.prefs.as_mut() {
            let ch = self.gfx.as_ref().map(|g| g.fonts.cell_h * 1.6).unwrap_or(24.0) as f64;
            let rows = match delta {
                MouseScrollDelta::LineDelta(_, dy) => dy as f64,
                MouseScrollDelta::PixelDelta(pos) => pos.y / ch,
            };
            self.prefs_wheel += rows;
            let n = self.prefs_wheel.trunc() as i32;
            self.prefs_wheel -= n as f64;
            if n != 0 {
                p.wheel(n);
                self.redraw();
            }
            return;
        }
        if self.branch_wheel(delta) {
            return;
        }
        if self.palette.is_none() && self.stats_scroll(delta) {
            return;
        }
        if self.palette.is_none() && self.diff_scroll(delta) {
            return;
        }
        if self.palette.is_none() && (self.sidebar_scroll(delta) || self.home_scroll(delta)) {
            return;
        }
        let (x, y) = self.mouse.pos;
        // Over the history menu, scrolling navigates commands; outside it, scrolling closes it.
        if let Some(h) = self.history.as_mut() {
            if self.history_drawn.as_ref().is_some_and(|d| d.rect.contains(x, y)) {
                let ch = self.gfx.as_ref().map(|g| g.fonts.cell_h * 1.55).unwrap_or(24.0) as f64;
                self.history_wheel += match delta {
                    MouseScrollDelta::LineDelta(_, dy) => dy as f64,
                    MouseScrollDelta::PixelDelta(pos) => pos.y / ch,
                };
                let n = self.history_wheel.trunc() as i32;
                self.history_wheel -= n as f64;
                if n != 0 {
                    h.move_by(-n);
                    self.redraw();
                }
                return;
            }
            self.history = None;
            self.redraw();
        }
        if self.palette.is_none() && (self.web_pip_scroll() || self.smart_scroll(delta) || self.web_scroll()) {
            return;
        }
        let Some((pid, rect)) = self.pane_at(x, y) else { return };
        let ch = self.gfx.as_ref().map(|g| g.fonts.cell_h).unwrap_or(16.0) as f64;
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, dy) => dy as f64 * 3.0,
            MouseScrollDelta::PixelDelta(pos) => pos.y / ch,
        };
        let pt = self.grid_point(pid, rect, x, y).map(|(p, _)| p);
        let shift = self.mods.shift_key();
        let Some(p) = self.panes.get_mut(&pid) else { return };
        p.scroll_accum += lines;
        let n = p.scroll_accum.trunc() as i32;
        p.scroll_accum -= n as f64;
        if n == 0 {
            return;
        }
        let mode = *p.shared.lock().term.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !shift {
            if let Some(pt) = pt {
                let code = if n > 0 { 64 } else { 65 };
                for _ in 0..n.unsigned_abs().min(20) {
                    self.mouse_report(pid, code, true, false, pt);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) && !shift {
            let seq: &[u8] = if n > 0 { b"\x1bOA" } else { b"\x1bOB" };
            p.write(seq.repeat(n.unsigned_abs() as usize));
        } else {
            p.shared.lock().term.scroll_display(Scroll::Delta(n));
            p.scrolled();
            self.redraw();
        }
    }

    // ───────────────────────── Render ─────────────────────────

    /// Paints the current window. `sync`: on resize, present synchronously with the new
    /// window size (see `Renderer::submit`).
    fn render(&mut self, sync: bool) {
        static SCREENSHOT_NOW: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        let screenshot_now = SCREENSHOT_NOW.get_or_init(|| std::env::var("MIDTERM_SCREENSHOT_NOW").ok()).as_deref();
        if self.occluded && screenshot_now.is_none() {
            return;
        }
        self.prune_homes();
        self.check_history();
        self.prune_notices();
        let diff_covers = self.diff_covers();
        // Current visible width while opening or closing (`motion::SideAnim`).
        let sliding = self.side_shown();
        let side_w = sliding.map_or_else(|| self.sidebar_width(), |s| s.0);
        let agents_vis = !diff_covers
            && self.smart_here(crate::smart::Kind::Agents).is_some_and(|id| !self.layout.folded.contains(&id));
        // Data for smart panels (across all windows) and top-bar buttons.
        // Only build the full row list when the sidebar or agents panel is visible.
        let need_agents = side_w > 0.0 || agents_vis;
        let (agent_rows, bar_state, any_agent) = if need_agents {
            let (rows, unseen) = self.agent_rows();
            let bar = self.bar_state(&rows, unseen);
            let any = !rows.is_empty();
            (rows, bar, any)
        } else {
            let (bar, any) = self.bar_state_fast();
            (Vec::new(), bar, any)
        };
        // Request macOS notification permission when the first agent is seen (OS prompts once),
        // not on the first notice, which would otherwise be missed.
        if any_agent && self.cfg.agent_notifications {
            crate::notify::request_permission();
        }
        let spin = self.spin_step();
        // After a brief idle period, Core Animation drives cursor blinking (see `blink`).
        let blink = self.blink_ms().filter(|&ms| ms >= blink::SHOW_MS).map(|_| self.blink_epoch);
        self.blink_drawn = blink.is_some();
        self.fade_drawn = self.prompt_fade().map(|(step, _)| step);
        self.scrollbar_drawn = self.scrollbars().map(|(step, _)| step);
        let traffic = self.bar_inset();
        let bare_home = self.active_is_home();
        let show_tools = self.show_top_tools();
        let space_infos = self.space_infos();
        let space_inset = sliding.map_or_else(|| self.space_bar_inset(), |s| s.1);
        let toggle = self.sidebar_toggle_rect();
        let focused_id = self.focused_id();
        let title_owned = self.window_title();
        let title = title_owned.as_str();
        let window_focused = self.focused;
        let composing = self.composer_pane();
        let dim_inactive = self.cfg.dim_inactive_panes;
        let stats_rect = self.stats_follow();
        // While the sidebar is focused, draw panes as unfocused.
        let diff_focus = self.diff_focused() || self.sidebar.focused;
        let hover = (!self.mouse.outside && !self.space_motion.dragging()).then_some(self.mouse.pos);
        let now = Instant::now();
        self.keycast_drawn = self.keycast.state(now).map(|c| c.1);
        let mut marquee_wake: Option<f32> = None;
        let visible = |kind| !diff_covers && self.smart_here(kind).is_some_and(|id| !self.layout.folded.contains(&id));
        let port_rows = if visible(crate::smart::Kind::Ports) { self.port_rows(&self.ports.list) } else { Vec::new() };
        let proc_rows = if visible(crate::smart::Kind::Procs) { self.proc_rows(&self.procs.list) } else { Vec::new() };
        let stopping = self.ports_stopping();
        let smart_data = self.smart_data(&agent_rows, &port_rows, &proc_rows, &stopping, spin);
        // When collapsed, the toggle button badges pending attention: an agent needing input
        // or one that finished unseen.
        let toggle_badge = if bar_state.waiting > 0 {
            Some(self.theme.ansi[3])
        } else if bar_state.unseen {
            Some(self.theme.success)
        } else {
            None
        };
        let occluded = self.occluded;
        // Disable animations under Reduce Motion or when the window is occluded.
        let still = occluded || crate::anim::reduced();
        // Hovered button (fades in): from the top bar (using last frame's layout) or a pane header.
        let over_bar = hover.and_then(|(x, y)| {
            let b = self.layout.bar.as_ref()?;
            [b.agents, b.ports, b.procs, b.stats, b.remote, b.revoke, b.update]
                .iter()
                .position(|r| r.w > 0.0 && r.contains(x, y))
        });
        let over_card = self.float_hover.filter(|(_, h)| h.is_button());
        let lit = over_bar
            .map(|i| HoverKey::Bar(i as u8))
            .or(over_card.map(|(id, h)| HoverKey::Card(id, h)))
            .or(self.web_pip_hover().map(HoverKey::Pip));
        self.hovers.set(lit, now);
        let bar_glow: [f32; 7] = std::array::from_fn(|i| self.hovers.amount(HoverKey::Bar(i as u8), now));
        // Bottom toast: visibility and remaining upward slide. Fades out in place on exit;
        // skips the slide-in under Reduce Motion.
        let toast_k = self.toast_presence(now);
        let leaving_home = self.home_leaving_alpha(now);
        let leaving =
            self.toast.as_ref().is_some_and(|(_, _, until)| now + TOAST_OUT.mul_f32(crate::anim::slow()) >= *until);
        let toast_rise = if still || leaving { 0.0 } else { 1.0 - toast_k.unwrap_or(1.0) };
        let flash = self.flash_alpha();
        // Web views float above the window: keep notices and toasts to their left.
        let web_free = self.web_free_right();
        // Each pane's position for this frame (animated on split, close, maximize…: `motion`).
        // During a space switch, the first `left` entries belong to the outgoing space (`motion::SpaceAnim`).
        let (mut pane_jobs, left) = self.pane_jobs_split();
        // Rearranging a pane: drop slot and cursor label drawn above everything else
        // (while the dragged card dims).
        let arrange = self.arrange_view(&mut pane_jobs);
        // Floating panes, bottom to top: each occludes what lies underneath (`set_occluders`).
        // Cards returning from floating go last so they stay above others while landing.
        let mut card_chrome = self.card_chrome(&pane_jobs);
        let lifted = self.lifted();
        crate::sort::by_key(&mut card_chrome, |c| lifted.contains(&c.id()));
        let lift = card_chrome.iter().filter(|c| lifted.contains(&c.id())).count();
        let base = card_chrome.len() - lift;
        let float_chrome = self.float_chrome(&pane_jobs);
        let left_chrome = self.left_chrome(&pane_jobs[..left]);
        let upper = || card_chrome[base..].iter().chain(&float_chrome);
        let mut occluders: Vec<[f32; 4]> = upper().map(|c| c.frame()).collect();
        occluders.extend(arrange.as_ref().and_then(|a| a.occluder()));
        // Same occlusion order for web views, which sit above Metal content (`web_sync`).
        let web_above: Vec<(usize, [f32; 4])> = upper()
            .map(|c| (c.id(), c.frame()))
            .chain(arrange.as_ref().and_then(|a| a.occluder()).map(|f| (usize::MAX, f)))
            .collect();
        let z_of = |id: usize| upper().position(|c| c.id() == id).map_or(0, |i| i + 1);
        // During a space switch, outgoing floats still occlude their own space underneath
        // while fading out (not the incoming space they cross-fade with).
        let left_floats: Vec<(usize, [f32; 4])> = match &self.space_anim {
            Some(sa) => left_chrome
                .iter()
                .filter(|c| sa.floats.iter().any(|g| g.id == c.id()))
                .map(|c| (c.id(), c.frame()))
                .collect(),
            None => Vec::new(),
        };
        let left_occluders: Vec<[f32; 4]> = left_floats.iter().map(|(_, f)| *f).collect();
        let left_z = |id: usize| left_floats.iter().position(|(i, _)| *i == id).map_or(0, |i| i + 1);
        let transition = self.layout_anim.is_some() || self.space_anim.is_some() || sliding.is_some();
        let Some(g) = self.gfx.as_mut() else { return };
        g.last_frame = now;
        g.animation_due = None;
        // Transitions repaint nearly the whole window every frame: use Metal from frame one
        // (CPU rendering would run at half the frame rate on the first frames).
        if transition {
            g.renderer.prefer_gpu();
        }
        let size = g.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let (w, h) = (size.width as f32, size.height as f32);
        let scale = g.scale;
        let pad = self.cfg.grid_pad(scale);
        let multi = self.layout.panes.len() > 1;
        let mut cursor_px = None;
        let mut history_drawn = None;

        for _attempt in 0..2 {
            self.frame.clear();
            let mut ctx = Ctx {
                frame: &mut self.frame,
                renderer: &mut g.renderer,
                fonts: &mut g.fonts,
                theme: &self.theme,
                scale: g.scale,
                redact: self.cfg.stream_mode,
                ligatures: self.cfg.ligatures && cfg!(target_os = "macos"),
            };
            self.queue.begin_frame();
            // Auto-fitted canvas cards, with free-floating panes on top. Hovering a header
            // scrolls truncated titles.
            let header_hover = self.float_hover.filter(|(_, h)| h.on_header()).map(|(id, _)| id);
            draw::track_marquees(&mut self.marquees, header_hover.filter(|_| !diff_covers), now);
            let mut chrome_wake = |n: Option<f32>| {
                if let Some(n) = n {
                    marquee_wake = Some(marquee_wake.map_or(n, |w: f32| w.min(n)));
                }
            };
            // During a space switch, clip everything to the stage (`motion::SpaceAnim`).
            let stage = self.space_anim.as_ref().map(|a| [a.stage.x, a.stage.y, a.stage.w, a.stage.h]);
            // Closing panes animate behind remaining cards: any part beneath a card is occluded
            // across all layers (`set_occluders`). On a space switch, the outgoing space
            // cross-fades with the incoming one instead of being clipped by it.
            let under: Vec<[f32; 4]> = if stage.is_some() {
                Vec::new()
            } else {
                card_chrome.iter().chain(&float_chrome).map(|c| c.frame()).collect()
            };
            // Chrome for the outgoing space (or closing panes), drawn underneath.
            ctx.frame.set_clip(stage);
            ctx.frame.set_occluders(&under);
            for c in left_chrome.iter().filter(|_| !diff_covers) {
                chrome_wake(floatglue::draw_chrome(&mut ctx, c, spin, None, now));
            }
            let shown = |id: usize| card_chrome.iter().chain(&float_chrome).any(|c| c.id() == id);
            self.marquees.retain(|m| shown(m.id) && (m.hovered || m.shift > 0.0));
            // Fading state for the previous pane (see `motion`) and per-pane clipping.
            let floating_folded = !bare_home;
            let mut faded: Option<(crate::renderer::Mark, f32)> = None;
            for k in 0..=pane_jobs.len() {
                if let Some((m, a)) = faded.take() {
                    ctx.frame.fade_since(m, a);
                }
                // Chrome for the current space, drawn over what remains of the outgoing one.
                if k == left && !diff_covers {
                    ctx.frame.set_clip(stage);
                    for (i, c) in card_chrome.iter().enumerate() {
                        ctx.frame.set_occluders(&occluders[(i + 1).saturating_sub(base)..]);
                        let m = self.marquees.iter_mut().find(|m| m.id == c.id());
                        chrome_wake(floatglue::draw_chrome(&mut ctx, c, spin, m, now));
                    }
                    for (k, c) in float_chrome.iter().enumerate() {
                        ctx.frame.set_occluders(&occluders[lift + k + 1..]);
                        let m = self.marquees.iter_mut().find(|m| m.id == c.id());
                        chrome_wake(floatglue::draw_chrome(&mut ctx, c, spin, m, now));
                    }
                }
                let Some(job) = pane_jobs.get(k).filter(|_| !diff_covers) else { continue };
                ctx.frame.set_clip(job.clip.map(|c| [c.x, c.y, c.w, c.h]));
                if k < left && stage.is_some() {
                    ctx.frame.set_occluders(&left_occluders[left_z(job.id)..]);
                } else if k < left {
                    ctx.frame.set_occluders(&under);
                } else {
                    ctx.frame.set_occluders(&occluders[z_of(job.id).min(occluders.len())..]);
                }
                if job.alpha < 1.0 {
                    faded = Some((ctx.frame.mark(), job.alpha));
                }
                let (pid, rect, folded_here) = (&job.id, &job.rect, job.folded);
                // Also include a closing browser pane (`Dying::web`) while animating out.
                let wp = match self.webs.get_mut(pid) {
                    Some(w) => Some(w),
                    None => self.dying.iter_mut().find(|d| d.id == *pid).and_then(|d| d.web.as_mut()),
                };
                if let Some(wp) = wp {
                    if folded_here {
                        let label = wp.label();
                        let f = draw::Folded {
                            rect: *rect,
                            label: &label,
                            agent: None,
                            icon: crate::icons::Icon::Globe,
                            status: Activity::default(),
                            done: None,
                            hovered: self.mouse.folded == Some(*pid),
                            floating: floating_folded,
                        };
                        draw::draw_folded(&mut ctx, &f, spin);
                    } else {
                        let focused = Some(*pid) == focused_id && !diff_focus;
                        let info = wp.info();
                        // The native web view follows the pane during transitions (`web_sync`).
                        wp.clip = job.clip;
                        wp.alpha = job.alpha;
                        wp.layout_to = job
                            .clip
                            .and_then(|_| self.layout.rect_of(*pid))
                            .filter(|_| !self.layout.folded.contains(pid));
                        wp.drawn = true;
                        wp.draw(&mut ctx, *rect, focused, &info);
                    }
                    continue;
                }
                if let Some(sp) = self.smart.get_mut(pid) {
                    if folded_here {
                        let f = draw::Folded {
                            rect: *rect,
                            label: sp.kind.title(),
                            agent: None,
                            icon: sp.kind.icon(),
                            status: Self::smart_folded_status(sp.kind, &bar_state),
                            done: None,
                            hovered: self.mouse.folded == Some(*pid),
                            floating: floating_folded,
                        };
                        draw::draw_folded(&mut ctx, &f, spin);
                    } else {
                        let focused = Some(*pid) == focused_id && !diff_focus;
                        sp.draw(&mut ctx, *rect, focused, &smart_data);
                    }
                    continue;
                }
                if let Some(home) = self.homes.get_mut(pid) {
                    if folded_here {
                        let f = draw::Folded {
                            rect: *rect,
                            label: i18n::t(S::HomeTab),
                            agent: None,
                            icon: crate::icons::Icon::Bot,
                            status: Activity::default(),
                            done: None,
                            hovered: self.mouse.folded == Some(*pid),
                            floating: floating_folded,
                        };
                        draw::draw_folded(&mut ctx, &f, spin);
                    } else {
                        let focused = Some(*pid) == focused_id && !diff_focus && window_focused;
                        let preedit = if focused { self.preedit.as_deref() } else { None };
                        let caret = home.draw(&mut ctx, *rect, focused, preedit);
                        if focused {
                            cursor_px = caret;
                        }
                    }
                    continue;
                }
                // Closing while showing the home screen: animate out with it.
                if let Some(home) = self.dying.iter_mut().find(|d| d.id == *pid).and_then(|d| d.home.as_mut()) {
                    if folded_here {
                        let f = draw::Folded {
                            rect: *rect,
                            label: i18n::t(S::HomeTab),
                            agent: None,
                            icon: crate::icons::Icon::Bot,
                            status: Activity::default(),
                            done: None,
                            hovered: false,
                            floating: floating_folded,
                        };
                        draw::draw_folded(&mut ctx, &f, spin);
                    } else {
                        home.draw(&mut ctx, *rect, false, None);
                    }
                    continue;
                }
                let dying = || self.dying.iter().find(|d| d.id == *pid).and_then(|d| d.pane.as_ref());
                let Some(pane) = self.panes.get(pid).or_else(dying) else { continue };
                if folded_here {
                    let label = pane_label(pane);
                    let f = draw::Folded {
                        rect: *rect,
                        label: &label,
                        agent: pane.agent,
                        icon: crate::icons::Icon::Terminal,
                        status: pane.activity(),
                        done: pane.done_folded,
                        hovered: self.mouse.folded == Some(*pid),
                        floating: floating_folded,
                    };
                    draw::draw_folded(&mut ctx, &f, spin);
                    continue;
                }
                // Leaving the home screen: the terminal fades in as the home screen fades out.
                let home_out = leaving_home.filter(|_| self.home_leaving.as_ref().is_some_and(|(id, ..)| id == pid));
                let appearing = home_out.map(|_| ctx.frame.mark());
                let focused = Some(*pid) == focused_id;
                let search = self.search.as_mut().filter(|s| s.pane == *pid);
                let link = self.hovered_link.as_ref().filter(|(p, _)| p == pid).map(|(_, l)| l);
                let hovered_block = self.hovered_block.filter(|(p, _)| p == pid).map(|(_, b)| b);
                // Highlighted chip: the branch chip while its menu is open, or otherwise the
                // clickable chip under the mouse.
                let chip = self.branches.as_ref().filter(|m| m.pane == *pid).and(self.branch_chip.as_ref());
                let chip = chip.or(self.hovered_chip.as_ref().filter(|(p, _)| p == pid).map(|(_, l)| l));
                let drawn = draw::draw_pane(
                    &mut ctx,
                    pane,
                    PaneDraw {
                        rect: *rect,
                        pad,
                        focused: focused && !diff_focus && composing != Some(*pid),
                        window_focused,
                        dim: dim_inactive && multi && !focused,
                        search,
                        hovered_block,
                        link,
                        preedit: if focused && !diff_focus { self.preedit.as_deref() } else { None },
                        chip,
                    },
                );
                if focused {
                    cursor_px = drawn.cursor;
                }
                if let Some(h) = self.peek.on(*pid) {
                    let (origin, offset, rows) = {
                        let s = pane.shared.lock();
                        let origin = draw::grid_origin(&s.term, *rect, pad, ctx.fonts.cell_h);
                        (origin, s.term.grid().display_offset() as i32, s.term.screen_lines())
                    };
                    crate::peek::draw_underline(&mut ctx, &h.hit, origin, offset, rows);
                }
                crate::urls::draw(&mut ctx, pane, *rect, pad, self.url_hover.as_ref().filter(|h| h.pane == *pid));
                if !diff_covers {
                    let typing = composing == Some(*pid) && window_focused;
                    let caret = self.queue.draw(&mut ctx, *pid, *rect, hover, typing, self.preedit.as_deref());
                    if caret.is_some() {
                        cursor_px = caret;
                    }
                }
                if let Some((m, a)) = appearing.zip(home_out) {
                    ctx.frame.fade_since(m, 1.0 - a);
                }
                // Home screen giving way to this terminal, fading out on top.
                if let Some((a, (_, home, ..))) = home_out.zip(self.home_leaving.as_mut()) {
                    let m = ctx.frame.mark();
                    home.draw(&mut ctx, *rect, false, None);
                    ctx.frame.fade_since(m, a);
                }
            }
            if let Some((m, a)) = faded.take() {
                ctx.frame.fade_since(m, a);
            }
            ctx.frame.set_clip(None);
            ctx.frame.set_occluders(&occluders);
            if let Some((pid, a)) = flash.filter(|_| !diff_covers) {
                if let Some(r) = self.layout.rect_of(pid) {
                    draw::draw_flash(&mut ctx, r, a);
                }
            }
            let dragged_divider = self.mouse.divider.map(|(i, _)| i);
            if !diff_covers {
                if let Some(idx) = dragged_divider.or(self.hovered_divider) {
                    if let Some(d) = self.layout.dividers.iter().find(|d| d.index == idx) {
                        floatglue::draw_card_gap_handle(&mut ctx, d, dragged_divider.is_some());
                    }
                }
            }
            ctx.frame.set_occluders(&[]);
            if let Some(a) = arrange.as_ref().filter(|_| !diff_covers) {
                floatglue::draw_arrange(&mut ctx, a, spin);
            }
            if let (Some(sv), Some(r)) = (self.stats.as_mut(), stats_rect) {
                sv.draw(&mut ctx, r, spin, self.stats_progress.as_deref());
            } else if let Some(d) = self.file_panel.as_mut().or(self.diff.as_mut()) {
                if let Some(caret) = d.draw(&mut ctx, self.preedit.as_deref()) {
                    cursor_px = Some(caret);
                }
            }
            let remote_on = self.remote.link.is_some();
            let update_label = self.update.button_label();
            let bar = draw::tab_bar_layout(
                ctx.fonts,
                g.scale,
                w,
                space_inset,
                &space_infos,
                show_tools,
                remote_on,
                update_label.as_deref(),
            );
            if let Some(n) = draw::draw_tab_bar(
                &mut ctx,
                &bar,
                &space_infos,
                hover,
                spin,
                &mut self.space_marquees,
                &mut self.space_motion,
                still,
                now,
            ) {
                marquee_wake = Some(marquee_wake.map_or(n, |w: f32| w.min(n)));
            }
            let [a, p, q, st, rm, revoke, upd] = bar_glow;
            if bar.ports.w > 0.0 {
                crate::smart::draw_bar_buttons(&mut ctx, [bar.agents, bar.ports, bar.procs], &bar_state, [a, p, q]);
                crate::stats::draw_bar_button(&mut ctx, bar.stats, self.stats.is_some(), st);
            }
            remoteglue::draw_bar_button(&mut ctx, bar.remote, &self.remote, rm);
            if bar.update.w > 0.0 {
                updateglue::draw_bar_button(&mut ctx, bar.update, &self.update, upd, now);
            }
            if side_w > 0.0 {
                let r = Rect::new(0.0, 0.0, side_w, h);
                self.sidebar.sliding = sliding.map(|s| s.2);
                self.sidebar.open_file = self.file_panel.as_ref().and_then(|v| v.file.as_ref()).map(|f| f.path.clone());
                // Pass all agents: the sidebar fades out those filtered out by tab or search.
                self.sidebar.draw(
                    &mut ctx,
                    r,
                    traffic,
                    &smart_data,
                    &self.archive.entries,
                    &self.account_usage.accounts,
                    w,
                );
            } else if let Some(t) =
                toggle.or_else(|| toggle_badge.map(|_| crate::sidebar::toggle_rect(ctx.fonts, g.scale, traffic)))
            {
                crate::sidebar::draw_toggle(&mut ctx, t, false, self.sidebar.toggle_hover, toggle_badge);
            }
            // When the changes panel is fullscreen, no terminal panes are visible.
            if let Some(s) = self.search.as_ref().filter(|_| !diff_covers) {
                if let Some(r) = self.layout.rect_of(s.pane) {
                    let lay = draw::search_layout(ctx.fonts, ctx.scale, r);
                    draw::draw_search(&mut ctx, &lay, s);
                }
            }
            history_drawn = None;
            if let Some(hm) = self.history.as_ref().filter(|_| !diff_covers) {
                let rect = self.layout.rect_of(hm.pane);
                if let (Some(rect), Some(p)) = (rect, self.panes.get(&hm.pane)) {
                    let (anchor, (_, top)) = {
                        let s = p.shared.lock();
                        (history::anchor(&s), draw::grid_origin(&s.term, rect, pad, ctx.fonts.cell_h))
                    };
                    history_drawn = Some(history::draw(&mut ctx, hm, rect, pad, top, anchor, hover));
                }
            }
            if let (Some(hv), Some(p)) = (self.peek.hover.as_ref(), self.peek.shown.as_ref()) {
                let rect = self.layout.rect_of(hv.pane);
                let pane = self.panes.get(&hv.pane);
                if let (Some(r), Some(pane), false) = (rect, pane, diff_covers || self.palette.is_some()) {
                    let ch = ctx.fonts.cell_h;
                    let ((_, oy), offset) = {
                        let s = pane.shared.lock();
                        (draw::grid_origin(&s.term, r, pad, ch), s.term.grid().display_offset() as i32)
                    };
                    let first = hv.hit.runs.first().map_or(0, |r| r.line) + offset;
                    let last = hv.hit.runs.last().map_or(0, |r| r.line) + offset;
                    let row = (oy + first as f32 * ch, oy + (last + 1) as f32 * ch);
                    let area = Rect::new(0.0, bar.height, w, h - bar.height);
                    crate::peek::draw_card(&mut ctx, p, hv.mouse, row, area);
                }
            }
            let pane = self.branches.as_ref().and_then(|m| self.layout.rect_of(m.pane)).filter(|_| !diff_covers);
            let area = Rect::new(0.0, bar.height, w, h - bar.height);
            branchglue::draw_branches(&mut ctx, &mut self.branches, pane, area);
            if !diff_covers && self.palette.is_none() && self.prefs.is_none() {
                if let Some(pip_id) = self
                    .tabs
                    .get(self.active)
                    .and_then(|t| self.web_pips.iter().find(|(_, p)| t.root.contains(p.owner)).map(|(id, _)| *id))
                {
                    let glow = crate::webpip::BUTTONS.map(|b| (b, self.hovers.amount(HoverKey::Pip(b), now)));
                    if let Some(pip) = self.web_pips.get_mut(&pip_id) {
                        let pip_area = Rect::new(side_w, bar.height, (w - side_w).max(0.0), (h - bar.height).max(0.0));
                        let info = pip.info();
                        pip.draw(&mut ctx, pip_area, &info, &glow);
                    }
                }
            }
            // Palette and preferences fade in with a subtle downward slide when opened.
            let drop = |k: f32| ((1.0 - k) * crate::anim::OPEN_DROP_PT * g.scale).round();
            if let Some(pal) = &self.palette {
                let k = crate::anim::opening(pal.opened, now);
                let top = bar.height + 40.0 * g.scale - drop(k);
                let lay = draw::palette_layout(ctx.fonts, g.scale, w, top, pal, self.palette_scroll);
                let mark = ctx.frame.mark();
                draw::draw_palette(&mut ctx, &lay, pal, self.palette_scroll, self.palette_hover, (w, h));
                if k < 1.0 {
                    ctx.frame.fade_since(mark, k);
                }
            }
            if let Some(p) = self.prefs.as_mut() {
                let k = crate::anim::opening(p.opened, now);
                let mark = ctx.frame.mark();
                prefs::draw(&mut ctx, p, &self.cfg, (w, h), bar.height + 28.0 * g.scale - drop(k));
                if k < 1.0 {
                    ctx.frame.fade_since(mark, k);
                }
            }
            if let Some(card) = self.remote.card.as_mut() {
                remoteglue::draw_card(&mut ctx, card, self.remote.link.as_ref(), (w, h), bar.height, now);
            }
            if let Some(card) = self.update.whats_new.as_mut() {
                updateglue::draw_whats_new(&mut ctx, card, (w, h), bar.height, now);
            }
            if let Some(dlg) = self.confirm.as_mut() {
                dlg.draw(&mut ctx, w, h);
            }
            if let Some(menu) = self.context_menu.as_mut() {
                menu.draw(&mut ctx, w, h);
            }
            if let Some(dlg) = self.input_dialog.as_mut() {
                dlg.draw(&mut ctx, w, h);
            }
            if let Some(ps) = self.project_search.as_mut() {
                let k = crate::anim::opening(ps.opened, now);
                let top = bar.height + 40.0 * g.scale - drop(k);
                let mark = ctx.frame.mark();
                ps.draw(&mut ctx, w, h, top);
                if k < 1.0 {
                    ctx.frame.fade_since(mark, k);
                }
            }
            if bar.revoke.w > 0.0 {
                remoteglue::draw_revoke(&mut ctx, bar.revoke, revoke);
            }
            // With the stream-mode keycast visible, stack the toast above it.
            let keys_h = crate::keycast::draw(&mut ctx, &self.keycast, (w, h), now);
            if let (Some((t, ..)), Some(k)) = (&self.toast, toast_k) {
                draw::draw_toast(&mut ctx, t, (web_free.unwrap_or(w), h - keys_h), k, toast_rise);
            }
            // Agent notices below the top-bar buttons (focused window only).
            self.notices_drawn = if window_focused && self.palette.is_none() && self.prefs.is_none() {
                let (right, top) =
                    (web_free.unwrap_or(w) - (10.0 * g.scale).round(), bar.height + (10.0 * g.scale).round());
                crate::smart::draw_notices(&mut ctx, &mut self.notices, right, top, hover, now)
            } else {
                Vec::new()
            };
            // Tooltips for each top-bar button with its shortcut.
            if let Some((x, y)) = hover
                .filter(|_| self.palette.is_none() && self.remote.card.is_none() && self.update.whats_new.is_none())
            {
                let tips = [
                    (bar.new_space, i18n::t(S::ActNewSpace), "⌘T"),
                    (bar.agents, crate::smart::Kind::Agents.title(), "⇧⌘A"),
                    (bar.ports, crate::smart::Kind::Ports.title(), "⇧⌘L"),
                    (bar.procs, crate::smart::Kind::Procs.title(), "⇧⌘M"),
                    (bar.stats, i18n::t(S::StatsTitle), "⇧⌘U"),
                    (bar.remote, i18n::t(S::RemoteTitle), ""),
                    (bar.revoke, i18n::t(S::RemoteOffTip), ""),
                ];
                if bar.update.w > 0.0 && bar.update.contains(x, y) {
                    updateglue::draw_tooltip(&mut ctx, bar.update, &self.update, w);
                } else if let Some((r, label, keys)) = tips.iter().find(|(r, _, _)| r.w > 0.0 && r.contains(x, y)) {
                    crate::smart::draw_tooltip(&mut ctx, *r, label, keys, w);
                } else if let Some(t) = toggle.filter(|t| t.contains(x, y)) {
                    crate::smart::draw_tooltip(&mut ctx, t, i18n::t(S::SideShow), "⇧⌘A", w);
                } else if let Some((r, label)) =
                    self.url_hover.as_ref().and_then(|u| u.tip()).filter(|(r, _)| r.contains(x, y))
                {
                    // Output URL action buttons; place above if there is no room below.
                    let tip_h = crate::smart::tooltip_height(ctx.fonts);
                    let anchor = if r.y + r.h + tip_h + 12.0 * ctx.scale > h {
                        Rect::new(r.x, (r.y - tip_h - 12.0 * ctx.scale).round(), r.w, 0.0)
                    } else {
                        r
                    };
                    crate::smart::draw_tooltip(&mut ctx, anchor, label, "", w);
                } else if let Some((id, (r, label, keys))) = card_chrome
                    .iter()
                    .chain(&float_chrome)
                    .filter(|_| !diff_covers && self.float_drag.is_none())
                    .find_map(|c| Some((c.id(), c.button_tip(ctx.scale)?)))
                {
                    // Pane header buttons. Below the button is the pane; if it is a web view,
                    // the native view would cover the tooltip, so place it above instead.
                    let anchor = if self.webs.contains_key(&id) {
                        let tip_h = crate::smart::tooltip_height(ctx.fonts);
                        Rect::new(r.x, (r.y - tip_h - 12.0 * ctx.scale).round(), r.w, 0.0)
                    } else {
                        r
                    };
                    crate::smart::draw_tooltip(&mut ctx, anchor, label, keys, w);
                }
            }
            self.layout.bar = Some(bar);
            if !g.renderer.take_atlas_reset() {
                break;
            }
        }
        self.history_drawn = history_drawn;
        self.marquee_wake =
            marquee_wake.filter(|_| !occluded).map(|secs| now + Duration::from_secs_f32(secs).max(MARQUEE_FRAME));
        self.frame.blink = blink;
        self.frame.sprite_epoch = Some(self.spin_epoch);
        // When fully occluded nothing is visible and the layer would block up to 1s for a
        // drawable; repaint once exposed again.
        let clear = self.theme.bg.alpha(self.cfg.background_opacity);
        if (!occluded || screenshot_now.is_some())
            && !g.renderer.draw(&self.frame, size.width, size.height, clear, sync)
        {
            g.request_redraw();
        }

        if let Some((x, y)) = cursor_px {
            let key = (x as i32, y as i32);
            if self.last_ime != Some(key) {
                self.last_ime = Some(key);
                g.window.set_ime_cursor_area(
                    PhysicalPosition::new(x as f64, y as f64),
                    PhysicalSize::new(g.fonts.cell_w as f64, g.fonts.cell_h as f64),
                );
            }
        }
        #[cfg(feature = "memstats")]
        {
            static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
            let mut l = LAST.lock().unwrap();
            if l.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                *l = Some(Instant::now());
                crate::memstats::report();
            }
        }
        if title != self.last_title {
            if self.cfg.stream_mode {
                g.window.set_title(&crate::redact::mask(title));
            } else {
                g.window.set_title(title);
            }
            title.clone_into(&mut self.last_title);
            // AppKit repositions the window traffic lights when the title changes.
            windows::center_window_buttons(&g.window, draw::bar_height(&g.fonts, g.scale) / g.scale);
        }

        // Test helper: dump the frame to a PPM and exit (MIDTERM_SCREENSHOT=path).
        if let Some(path) = screenshot_now {
            let px = g.renderer.read_pixels(size.width, size.height);
            let mut out = format!("P6\n{} {}\n255\n", size.width, size.height).into_bytes();
            for p in px.as_chunks::<4>().0 {
                out.extend_from_slice(&p[..3]);
            }
            let _ = std::fs::write(path, out);
        }
        self.web_sync(&web_above, &left_floats);
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        // Open the first window at the position of the first saved window (or the last closed
        // one); the rest are opened in `restore_windows`.
        let (session, sidebar_closed) = self.session_to_restore();
        let first = session.as_ref().and_then(|s| s.windows.first().and_then(|w| w.frame).or(s.last));
        let (size, pos) = sessionglue::place(el, first);
        self.zoom = session.as_ref().and_then(|s| s.windows.first()).map_or(0.0, |w| w.zoom);
        // Restore collapsed state from the last window (each restored window keeps its own).
        if sidebar_closed {
            self.sidebar.open = false;
        }
        match self.init_gfx(el, size, pos) {
            Ok(g) => {
                self.gfx = Some(g);
                self.stamp = self.next_stamp();
            },
            Err(e) => {
                elog!("midterm: {e}");
                el.exit();
                return;
            },
        }
        if let Some(g) = &self.gfx {
            themes::set_system_dark(g.window.theme() != Some(winit::window::Theme::Light));
        }
        self.theme = self.build_theme();
        self.apply_window_opacity();
        self.init_notifications();
        self.remote_boot();
        crate::menu::install(self.proxy.clone());
        let restored = session.is_some_and(|s| self.restore_windows(el, s));
        if restored {
            let front = self.cur_id();
            for id in self.window_ids() {
                self.switch_to(id);
                self.relayout();
            }
            if let Some(f) = front {
                self.switch_to(f);
            }
        }
        // Without a saved session, open a clean home screen (no tabs); with a restored session,
        // show the floating cards directly without adding an extra home screen unless
        // `MIDTERM_HOME=1` explicitly requests it.
        let force_home = std::env::var("MIDTERM_HOME").as_deref() == Ok("1");
        if (!restored && homeglue::at_start(self.cfg.start_screen)) || force_home {
            self.new_home_tab(self.initial_cwd.clone());
        } else if !restored || self.initial_cwd.is_some() {
            self.new_tab(self.initial_cwd.clone());
        }
        for kind in std::mem::take(&mut self.initial_panels) {
            // `--agents`: agents live in the sidebar.
            if kind == crate::smart::Kind::Agents {
                self.sidebar.open = true;
                self.relayout();
            } else {
                self.smart_shortcut(kind);
            }
        }
        // Show after the window is open so there is time to read them.
        let notices: Vec<String> = self.startup_error.take().into_iter().chain(diffglue::rescued_notice()).collect();
        if !notices.is_empty() {
            self.toast(notices.join("\n"));
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Wakeup(pid) => {
                if self.panes.contains_key(&pid) {
                    // `p.dirty` is cleared in `draw_pane` during painting so bursts emit at most
                    // one `Wakeup` per frame, and hidden/occluded tabs do not wake the main thread
                    // until visible again. Clear it early only when pending `home_flush` or a
                    // waiting notice so we do not miss the next chunk.
                    if self.home_pending.contains_key(&pid) || self.has_waiting_notice(pid) {
                        if let Some(p) = self.panes.get(&pid) {
                            p.dirty.store(false, std::sync::atomic::Ordering::Release);
                        }
                    }
                    self.redraw_pane(pid);
                }
                self.home_flush(pid);
                if self.has_waiting_notice(pid) {
                    self.sync_waiting_notices(Instant::now());
                }
                // Text under the mouse may have shifted.
                if self.peek.on(pid).is_some() {
                    let (x, y) = self.mouse.pos;
                    self.update_peek(x, y, true);
                }
                // An agent started or exited (updating its tab logo) or its conversation topic
                // changed (Claude Code `/goal`, Antigravity).
                let mut redraw = self.refresh_agent(pid);
                let agy_query = self.panes.get_mut(&pid).and_then(|p| p.refresh_goal(&mut redraw));
                if let Some(query) = agy_query {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let title = crate::goal::read_antigravity(&query);
                        let _ = proxy.send_event(UserEvent::AgentTopic(pid, query.id, title));
                    });
                }
                if redraw && self.switch_to_pane(pid) {
                    self.redraw();
                }
            },
            UserEvent::Exited(pid) => {
                if self.panes.contains_key(&pid) {
                    self.switch_to_pane(pid);
                    if self.can_close_terminal(pid) {
                        self.close_pane(pid);
                    }
                } else {
                    self.closed_exited(pid);
                }
            },
            UserEvent::Prompt(pid) => {
                self.switch_to_pane(pid);
                if let Some(p) = self.panes.get_mut(&pid) {
                    p.prompt_arrived();
                    p.refresh_cwd_label();
                }
                self.home_flush(pid);
                // A command may have modified files (or switched repos): reload the diff panel.
                if self.diff.is_some() {
                    self.reload_diff();
                }
                self.files_sync(true);
                self.redraw();
            },
            UserEvent::Analysis(gen, revision, report) => {
                if self.switch_to_diff(gen) {
                    if let Some(d) = self.file_panel.as_mut().filter(|d| d.gen == gen) {
                        if d.analyzed(revision, *report) {
                            self.redraw();
                        }
                    }
                }
            },
            UserEvent::Source(gen, result) => {
                if self.switch_to_diff(gen) {
                    if let Some(d) = self.file_panel.as_mut().filter(|d| d.gen == gen) {
                        d.source_loaded(result);
                        d.start_analysis(self.proxy.clone());
                        self.redraw();
                    }
                }
            },
            UserEvent::Diff(set) => {
                if self.switch_to_diff(set.gen) {
                    self.diff_loaded(*set);
                }
            },
            UserEvent::HunkApplied(id, result) => self.hunk_applied(id, result),
            UserEvent::Git(id, done) => self.git_done(id, *done),
            UserEvent::Branches { pane, id, list } => self.branches_loaded(pane, id, list),
            UserEvent::Files(loaded) => self.files_loaded(*loaded),
            UserEvent::ProjectHits(id, hits) => self.project_hits(id, hits),
            UserEvent::Peek(loaded) => {
                self.switch_to_peek(&loaded);
                if self.peek.loaded(*loaded) {
                    self.redraw();
                }
            },
            UserEvent::Activity => {
                // Update even when all windows are hidden and the bar is not being drawn.
                #[cfg(target_os = "macos")]
                self.sync_dock_badge();
                self.redraw_all();
            },
            UserEvent::AgentAccounts(update) => {
                self.account_usage.loaded(update);
                self.redraw_all();
            },
            UserEvent::Ports(list) => self.ports_loaded(list),
            UserEvent::Procs(snap) => self.procs_loaded(*snap),
            UserEvent::FocusPane(pane) => self.go_to_pane(pane),
            UserEvent::QuakeToggle => {
                if let Some(g) = &self.gfx {
                    crate::quake::toggle_window(&g.window, self.cfg.quake_height);
                }
            },
            UserEvent::Picked { pane: Some(pane), folder, paths } => {
                self.switch_to_pane(pane);
                self.home_picked(pane, folder, paths);
            },
            UserEvent::Picked { pane: None, paths, .. } => {
                if let Some(dir) = paths.into_iter().next() {
                    crate::home::remember_folder(&dir);
                    self.new_home_tab(Some(dir));
                    self.focus_window();
                }
            },
            UserEvent::Web(pane, ev) => self.web_event(pane, ev),
            UserEvent::WebPickReady { pane, prompt } => self.web_pick_ready(pane, prompt),
            UserEvent::WebPorts(list) => self.web_ports_loaded(list),
            UserEvent::Voice(gen, ev) => self.voice_event(gen, ev),
            UserEvent::Mcp(call) => self.mcp_call(*call),
            UserEvent::Stats(data) => self.stats_loaded(*data),
            UserEvent::SidebarUsage(usage) => {
                self.sidebar_usage = usage;
                self.sidebar_usage_loading = false;
                self.sidebar_usage_due = Some(Instant::now() + Duration::from_secs(300));
                self.refresh_home_projects();
                self.redraw_all();
            },
            UserEvent::HomeModels(agent, list) => self.home_models_loaded(agent, list),
            UserEvent::AgentTopic(pid, id, title) => {
                if self.panes.get_mut(&pid).is_some_and(|p| p.apply_agent_topic(&id, title)) && self.switch_to_pane(pid)
                {
                    self.redraw();
                }
            },
            // The next autosave records it.
            UserEvent::CodexThread(pid, asked, thread) => {
                if let Some(p) = self.panes.get_mut(&pid) {
                    p.codex_answer(asked, thread);
                }
            },
            UserEvent::Menu(action) => self.handle_menu(action),
            UserEvent::Remote(ev) => {
                if let Some(ev) = ev.current() {
                    self.remote_event(ev);
                }
            },
            UserEvent::AgentsUpdated(list) => self.agents_updated(list),
            UserEvent::AppUpdate(ev) => self.app_update_event(ev),
            UserEvent::McpConnected(agents) => {
                let names: Vec<String> = agents.into_iter().map(crate::agentstatus::agent_name).collect();
                self.toast(i18n::tf(S::McpConnected, &[&names.join(", ")]));
            },
            UserEvent::AgentWaiting(pane) => {
                self.remote_agent_event(pane, None);
                self.agent_event(pane, None);
            },
            UserEvent::AgentDone { pane, ok, secs } => {
                // If prompts are queued and the agent finished cleanly (not waiting for permission),
                // automatically send the next queued message.
                // Re-check the agent: it may have exited or never been inspected if its tab was hidden.
                if self.refresh_agent(pane) {
                    self.redraw_all();
                }
                let (agent, waiting) = self.panes.get(&pane).map_or((None, false), |p| {
                    let st = crate::agentstatus::status(&p.shared.lock(), p.agent, Instant::now());
                    (p.agent, st.is_some_and(|st| st.state == crate::agentstatus::State::Waiting))
                });
                // Dequeue only if actually sent: with a pending permission, `send_prompt_to_pane`
                // refuses and the message waits for the next turn.
                let next = self.queue.after_turn(pane, ok, agent, waiting);
                if next.is_some_and(|next| self.send_prompt_to_pane(pane, next)) {
                    self.queue.pop_next(pane);
                    let left = self.queue.len(pane);
                    self.toast(i18n::tf(S::QueueSent, &[&left]));
                    self.redraw_all();
                    return;
                }
                self.remote_agent_event(pane, Some((ok, secs)));
                self.agent_event(pane, Some((ok, secs)));
                // Reflect files touched by the agent in the file tree.
                self.files_sync(true);
            },
            UserEvent::CommandDone { pane, exit, secs } => {
                self.switch_to_pane(pane);
                let ok = exit.unwrap_or(0) == 0;
                if self.tabs.iter().any(|t| t.root.is_folded(pane)) {
                    if let Some(p) = self.panes.get_mut(&pane) {
                        p.done_folded = Some(ok);
                    }
                }
                if !self.pane_visible(pane) {
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.root.contains(pane)) {
                        t.activity = Some(ok);
                    }
                }
                if secs >= self.cfg.notify_after_secs && !self.focused {
                    if let Some(g) = &self.gfx {
                        g.window.request_user_attention(Some(UserAttentionType::Informational));
                    }
                }
                self.redraw();
            },
            UserEvent::Term(pid, mailbox) => {
                self.switch_to_pane(pid);
                // Drain even if the pane is gone (recently closed, still reopenable).
                for e in mailbox.take() {
                    self.term_event(pid, e);
                }
            },
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if !self.switch_to(id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.close_window(),
            WindowEvent::RedrawRequested => {
                #[cfg(any(windows, target_os = "linux"))]
                if let Some(g) = &mut self.gfx {
                    g.renderer.redraw_requested();
                }
                self.render(false);
            },
            WindowEvent::Resized(size) => {
                self.relayout();
                // Paint immediately without waiting for RedrawRequested: macOS sends `Resized` for
                // each zoom step but pauses the event loop until done. If it arrived during another
                // event, winit queues it and delivers it after the window size has moved on; then
                // a normal redraw suffices (avoiding redundant renders when multiple queue up).
                if self.gfx.as_ref().is_some_and(|g| g.window.inner_size() == size) {
                    self.render(true);
                } else {
                    self.redraw();
                }
            },
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // winit also fires this at window creation with the scale `init_gfx` already used:
                // fonts are already loaded there, and reloading them added ~25 ms to startup.
                let same = self.gfx.as_ref().is_some_and(|g| g.scale == scale_factor as f32);
                if let Some(g) = self.gfx.as_mut() {
                    g.scale = scale_factor as f32;
                    g.renderer.set_scale(scale_factor);
                }
                if same {
                    self.relayout();
                    self.redraw();
                } else {
                    self.rebuild_fonts();
                }
            },
            WindowEvent::Occluded(o) => {
                self.occluded = o && !bench::ignore_occlusion();
                if !o {
                    #[cfg(any(windows, target_os = "linux"))]
                    if let Some(g) = &mut self.gfx {
                        g.renderer.expose();
                    }
                    self.center_window_buttons();
                    self.redraw();
                }
            },
            WindowEvent::ThemeChanged(t) => {
                themes::set_system_dark(t != winit::window::Theme::Light);
                self.theme = self.build_theme();
                self.redraw_all();
            },
            WindowEvent::Focused(f) => {
                self.focused = f;
                self.center_window_buttons();
                if f {
                    self.stamp = self.next_stamp();
                }
                if !f {
                    if self.space_motion.cancel() {
                        self.set_cursor_icon(CursorIcon::Default);
                    }
                    self.mods = ModifiersState::empty();
                    self.hovered_link = None;
                    self.peek.clear();
                }
                if f {
                    self.reload_config(false);
                    self.show_news();
                    if self.diff.is_some() {
                        self.reload_diff();
                    }
                    self.files_sync(true);
                }
                // Program focus reporting (`CSI I` / `CSI O`) is handled by `report_focus`.
                self.redraw();
            },
            WindowEvent::ModifiersChanged(m) => {
                let had_cmd = self.cmd_held();
                #[cfg(any(windows, target_os = "linux"))]
                {
                    self.ctrl_shift = m.state() == (ModifiersState::CONTROL | ModifiersState::SHIFT);
                }
                self.mods = crate::os::app_mods(m.state());
                self.lalt = m.lalt_state() == winit::keyboard::ModifiersKeyState::Pressed;
                self.ralt = m.ralt_state() == winit::keyboard::ModifiersKeyState::Pressed;
                if had_cmd != self.cmd_held() {
                    let (x, y) = self.mouse.pos;
                    self.on_mouse_move(x, y);
                    if !self.cmd_held() && self.hovered_link.take().is_some() {
                        self.redraw();
                    }
                }
            },
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                crate::os::touched();
                // On Linux menu shortcuts arrive here (on macOS they go through the menu bar).
                match crate::menu::shortcut(&event, self.mods) {
                    // Ctrl+Shift+Z in the editor is redo. Super+Z remains undo.
                    #[cfg(any(windows, target_os = "linux"))]
                    Some(crate::menu::MenuAction::Undo)
                        if self.ctrl_shift && self.active_reader().is_some_and(|d| d.focused && d.editing()) =>
                    {
                        self.handle_menu(crate::menu::MenuAction::Redo)
                    },
                    Some(action) => self.handle_menu(action),
                    None => self.on_key(event),
                }
            },
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, _) => {
                    self.preedit = (!text.is_empty()).then_some(text);
                    self.redraw();
                },
                Ime::Commit(text) => self.commit_text(text),
                _ => {},
            },
            WindowEvent::CursorMoved { position, .. } => self.on_mouse_move(position.x as f32, position.y as f32),
            WindowEvent::CursorLeft { .. } => {
                let prev_tools = self.show_top_tools();
                self.mouse.outside = true;
                let tools_changed = self.show_top_tools() != prev_tools;
                if tools_changed {
                    self.relayout();
                }
                let toggle = std::mem::take(&mut self.sidebar.toggle_hover);
                if self.sidebar.leave() | toggle | tools_changed | self.stats.as_mut().is_some_and(|s| s.leave()) {
                    self.redraw();
                }
                self.hover_notice(None);
                let over_bar = self.layout.bar.as_ref().is_some_and(|b| self.mouse.pos.1 < b.height);
                let divider = self.mouse.divider.is_none() && self.hovered_divider.take().is_some();
                let peek = self.peek.clear();
                let fold = self.mouse.folded.take().is_some();
                let palette = self.palette_hover.take().is_some();
                let search = self.search.as_mut().is_some_and(|s| s.hover.take().is_some());
                let chip = self.hovered_chip.take().is_some() | self.url_hover.take().is_some();
                let pip = self.web_pip_leave();
                let float = self.float_hover.take().is_some();
                if self.active_reader_mut().is_some_and(|d| d.leave()) {
                    self.redraw();
                }
                if self.hovered_block.take().is_some()
                    || divider
                    || peek
                    || fold
                    || palette
                    || search
                    || over_bar
                    || chip
                    || pip
                    || float
                {
                    self.redraw();
                }
            },
            WindowEvent::MouseInput { state, button, .. } => {
                crate::os::touched();
                self.on_mouse_button(state, button)
            },
            WindowEvent::MouseWheel { delta, .. } => self.on_scroll(delta),
            WindowEvent::DroppedFile(path) => self.drop_file(path),
            _ => {},
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.reap_windows();
        for req in std::mem::take(&mut self.new_windows) {
            self.open_window(el, req);
        }
        if self.exit {
            match self.diff_save_on_exit() {
                Ok(()) => {
                    el.exit();
                    return;
                },
                // Already warned and requested again: `exiting` will rescue a backup copy.
                Err(message) if self.exit_refused.as_ref() == Some(&message) => {
                    el.exit();
                    return;
                },
                Err(message) => {
                    self.exit = false;
                    self.toast(i18n::tf(S::DiffQuitAgain, &[&message]));
                    self.exit_refused = Some(message);
                },
            }
        }
        let mut wake = self.web_auto_wake();
        if let Some(t) = self.web_drive_wake() {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        if let Some(t) = self.autosave_tick() {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        if let Some(t) = self.closed_tick() {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        #[cfg(feature = "bench")]
        if let Some(t) = self.bench_tick() {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        // Focused window (most recently activated, in case one missed focus-loss) and its
        // focused pane.
        let mut front: Option<(u64, Option<usize>)> = None;
        if self.others.is_empty() {
            if let Some(t) = self.window_wake() {
                wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
            }
            if self.focused {
                front = Some((self.stamp, self.focused_id()));
            }
        } else {
            let home = self.cur_id();
            for id in self.window_ids() {
                self.switch_to(id);
                if let Some(t) = self.window_wake() {
                    wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
                }
                if self.focused && front.is_none_or(|(stamp, _)| self.stamp > stamp) {
                    front = Some((self.stamp, self.focused_id()));
                }
            }
            if let Some(h) = home {
                self.switch_to(h);
            }
        }
        self.report_focus(front.and_then(|(_, pane)| pane));
        el.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.diff_rescue_on_exit();
        crate::mcp::cleanup();
        self.save_session();
        self.flush_closed();
        // Close PTYs (sending SIGHUP to each shell without waiting: see `Drop for Pane`)
        // before dropping the windows.
        self.panes.clear();
        // Must happen before the display server connection closes (Linux).
        self.clipboard.release();
        // Surviving children (`nohup`, agent daemons) would keep the app in the Dock
        // "in the background" even after this process exits.
        crate::os::close_leftovers(crate::pane::HANGUP_GRACE, self.update.helper);
    }
}

impl App {
    /// Reports focus changes to panes: `now` gains focus and the previous pane loses it.
    /// Checked after every event batch so it covers all transitions (window, tab, pane, close…)
    /// at negligible cost when unchanged.
    fn report_focus(&mut self, now: Option<usize>) {
        if now == self.focus_pane {
            return;
        }
        if let Some(p) = self.focus_pane.and_then(|id| self.panes.get(&id)) {
            p.set_focus(false);
        }
        if let Some(p) = now.and_then(|id| self.panes.get(&id)) {
            p.set_focus(true);
        }
        self.focus_pane = now;
    }

    /// Per-window timers (file preview, toast, spinner, and cursor blink): schedules due
    /// frames and returns the next wake instant.
    fn window_wake(&mut self) -> Option<Instant> {
        let mut wake = self.smart_wake();
        if let Some(t) = self.sidebar_wake() {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        if let Some(t) = self.stats_wake() {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        if let Some(t) = self.update_wake() {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        // File preview: start loading after the mouse hovers over a path briefly.
        if let Some(due) = self.peek.due() {
            if Instant::now() >= due {
                let thumb = self.peek_thumb();
                if self.peek.start(&self.proxy, thumb) {
                    self.redraw();
                }
            } else {
                wake = Some(wake.map_or(due, |w: Instant| w.min(due)));
            }
        }
        if let Some((_, born, until)) = &self.toast {
            let now = Instant::now();
            // With animations off, no fade-in or fade-out: only one frame is needed on expiry.
            let slow = if crate::anim::off() { 0.0 } else { crate::anim::slow() };
            let (entered, leaves) =
                (*born + TOAST_IN.mul_f32(slow), until.checked_sub(TOAST_OUT.mul_f32(slow)).unwrap_or(*until));
            if now >= *until {
                self.toast = None;
                self.redraw();
            } else if now < entered || now >= leaves {
                // Entering or leaving: one frame per step.
                self.animate_after(crate::anim::FRAME);
            } else {
                wake = Some(wake.map_or(leaves, |w: Instant| w.min(leaves)));
            }
        }
        // Stream-mode keycast: one frame when fade starts, one per fade step, and a final one
        // to clear it.
        let keys = self.keycast.state(Instant::now());
        if keys.map(|k| k.1) != self.keycast_drawn {
            self.redraw();
        }
        if let Some((_, _, next)) = keys {
            wake = Some(wake.map_or(next, |w: Instant| w.min(next)));
        }
        // The activity spinner is driven by Core Animation: no frame requests needed.
        // Scrolling header titles: one frame per step while moving.
        if let Some(t) = self.marquee_wake {
            if Instant::now() >= t {
                self.marquee_wake = None;
                self.redraw();
            } else {
                wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
            }
        }
        // Cursor blink: one frame to hand off to Core Animation (or reclaim it), and none
        // while blinking.
        let blink = self.blink_ms();
        if blink.is_some_and(|ms| ms >= blink::SHOW_MS) != self.blink_drawn {
            self.redraw();
        }
        if blink.is_some_and(|ms| ms < blink::SHOW_MS) {
            let next = self.blink_epoch + Duration::from_millis(blink::SHOW_MS);
            wake = Some(wake.map_or(next, |w: Instant| w.min(next)));
        }
        if self.gfx.as_mut().is_some_and(|g| g.renderer.settle()) {
            self.redraw();
        }
        if let Some(t) = self.gfx.as_mut().and_then(|g| g.renderer.trim()) {
            wake = Some(wake.map_or(t, |w: Instant| w.min(t)));
        }
        if let Some(next) = self.flash_wake() {
            wake = Some(wake.map_or(next, |w: Instant| w.min(next)));
        }
        self.tick_motion();
        let now = Instant::now();
        if self.home_leaving.is_some() && (self.home_leaving_alpha(now).is_none() || self.occluded) {
            self.home_leaving = None;
            self.redraw();
        }
        self.prune_dying();
        let opening = [
            self.palette.as_ref().map(|p| p.opened),
            self.prefs.as_ref().map(|p| p.opened),
            self.remote.card.as_ref().map(|c| c.opened),
            self.update.whats_new.as_ref().map(|c| c.opened),
        ];
        if self.hovers.moving(now)
            || self.home_leaving.is_some()
            || opening.into_iter().flatten().any(|at| crate::anim::opening(at, now) < 1.0)
            || self.space_motion.moving(now)
        {
            self.animate_after(crate::anim::FRAME);
        }
        if let Some((g, at)) = self.gfx.as_mut().and_then(|g| g.animation_due.map(|at| (g, at))) {
            if now >= at {
                g.animation_due = None;
                g.request_redraw();
            } else {
                wake = Some(wake.map_or(at, |w| w.min(at)));
            }
        }
        // First-prompt chip fade-in: one frame per step while active.
        let fade = self.prompt_fade();
        if fade.map(|(step, _)| step) != self.fade_drawn {
            self.redraw();
        }
        if let Some((_, next)) = fade {
            wake = Some(wake.map_or(next, |w: Instant| w.min(next)));
        }
        // Scrollbars: one frame when fading begins, one per fade step, and a final one to hide.
        let bars = self.scrollbars();
        if bars.map(|(step, _)| step) != self.scrollbar_drawn {
            self.redraw();
        }
        if let Some((_, next)) = bars {
            wake = Some(wake.map_or(next, |w: Instant| w.min(next)));
        }
        wake
    }

    /// Visible scrollbars across open panes: a state token that changes on each step plus
    /// when the next step is due.
    fn scrollbars(&self) -> Option<(u64, Instant)> {
        if self.occluded {
            return None;
        }
        // Use home screen scrollbars (and momentum) instead of their underlying terminals.
        let bars = self.layout.panes.iter().filter_map(|(id, _)| match self.homes.get(id) {
            Some(h) => h.scroll_wake(),
            None => self.panes.get(id)?.scrollbar(),
        });
        bars.reduce(|(a, t), (b, u)| (a + b, t.min(u)))
    }

    /// First-prompt fade across visible panes in this window: a state token that changes on
    /// each step plus when the next step is due.
    fn prompt_fade(&self) -> Option<(u64, Instant)> {
        if self.occluded {
            return None;
        }
        let fades = self.layout.panes.iter().filter_map(|(id, _)| self.panes.get(id)?.prompt_fade());
        fades.reduce(|(a, t), (b, u)| (a + b, t.min(u)))
    }
}

#[cfg(test)]
mod tests {
    use super::{compose_label, toast_time, TOAST_FOR, TOAST_MAX};

    #[test]
    fn long_notices_stay_until_they_can_be_read() {
        assert_eq!(toast_time("Hunk descartado"), TOAST_FOR);
        assert!(toast_time(&"a".repeat(140)) > TOAST_FOR * 3);
        assert_eq!(toast_time(&"a".repeat(5000)), TOAST_MAX);
    }

    #[test]
    fn tab_label_is_path_command_and_agent_topic() {
        assert_eq!(compose_label("~/Dev", None, None, None), "~/Dev");
        assert_eq!(compose_label("~/Dev", Some("npm run dev"), None, None), "~/Dev · npm run dev");
        // With an agent, show only what it is doing: neither the directory nor the command.
        assert_eq!(
            compose_label("~/Dev/midterm", Some("claude"), Some("Arreglar tests"), Some("Claude Code")),
            "Arreglar tests"
        );
        // Before the first message (titled with its own name or empty), show the agent name.
        assert_eq!(compose_label("~/Dev", Some("claude"), Some("Claude Code"), Some("Claude Code")), "Claude Code");
        assert_eq!(compose_label("~/Dev", Some("claude"), None, Some("Claude Code")), "Claude Code");
        assert_eq!(compose_label("~/Dev", Some("codex --yolo"), Some("~/Dev"), Some("Codex")), "Codex");
        // Neither the program name, nor the directory, nor a shell title ending in the directory.
        assert_eq!(compose_label("~", Some("/usr/bin/htop -d 5"), Some("htop"), None), "~ · /usr/bin/htop -d 5");
        assert_eq!(compose_label("~/Dev", None, Some("midu@mac: ~/Dev"), None), "~/Dev");
        assert_eq!(compose_label("~/Dev", None, Some("vim notas.md"), None), "~/Dev · vim notas.md");
        // A multi-line command collapses into a single line.
        assert_eq!(
            compose_label("~", Some("for f in *\ndo echo $f\ndone"), None, None),
            "~ · for f in * do echo $f done"
        );
    }
}

/// Benchmark hooks (`scripts/bench`), enabled only with the `bench` feature.
mod bench {
    use winit::dpi::LogicalSize;

    /// Initial window size, in points: `MIDTERM_BENCH_SIZE=1512x950`.
    pub fn size() -> Option<LogicalSize<f64>> {
        #[cfg(feature = "bench")]
        {
            let v = std::env::var("MIDTERM_BENCH_SIZE").ok()?;
            let (w, h) = v.split_once('x')?;
            Some(LogicalSize::new(w.parse().ok()?, h.parse().ok()?))
        }
        #[cfg(not(feature = "bench"))]
        None
    }

    /// `MIDTERM_BENCH_UNOCCLUDED=1`: paint even when occluded (measurements do not depend
    /// on what is in front).
    pub fn ignore_occlusion() -> bool {
        cfg!(feature = "bench") && std::env::var_os("MIDTERM_BENCH_UNOCCLUDED").is_some()
    }

    #[cfg(feature = "bench")]
    pub(super) use super::native::{shot, window_number, window_shot};
}

#[cfg(feature = "bench")]
thread_local! {
    /// Remaining resize steps and when the next one is due.
    static BENCH_RESIZE: std::cell::Cell<(u32, Option<Instant>)> = const { std::cell::Cell::new((0, None)) };
}

#[cfg(feature = "bench")]
impl App {
    /// With `BENCH_OUT`, polls `$BENCH_OUT/cmd` every 100 ms and runs its lines in the current
    /// window: `tab`, `closetab`, `window`, `palette`, `web URL` (opens in the tab's browser),
    /// `do ACTION` (split, prefs, agents, ports, procs, changes, find, theme…),
    /// `search TEXT` (opens search with that query), `searchstep` (previous match),
    /// `tabdrag I X Y` (drags tab I to X, Y in points), `tabcancel`,
    /// `notices` (non-expiring sample notices), `news` (sample updates; unfocused waits for `focus 1`),
    /// `mouse X Y` (sets mouse position in points),
    /// `shot PATH` (captures the OS-composited window to a PPM),
    /// `resize N` (N resizes, one every 30 ms), `size WIDTH HEIGHT` (in points),
    /// `cast MODS KEY` or `cast text TEXT` (pushes a key to the stream-mode keycast),
    /// `hover X Y` (moves the mouse as if real: preview, links…),
    /// `focus 1|0` (gains or loses window focus without stealing OS focus), `quit` (like ⌘Q).
    /// Writes `$BENCH_OUT/cmd-done` when finished.
    fn bench_tick(&mut self) -> Option<Instant> {
        let dir = std::path::PathBuf::from(std::env::var_os("BENCH_OUT")?);
        let now = Instant::now();
        let file = dir.join("cmd");
        if let Ok(text) = std::fs::read_to_string(&file) {
            let _ = std::fs::remove_file(&file);
            for line in text.lines() {
                let mut it = line.split_whitespace();
                match it.next() {
                    Some("tab") => self.do_action(Action::NewTab),
                    Some("closetab") => self.do_action(Action::CloseTab),
                    Some("focus") => {
                        self.focused = it.next() != Some("0");
                        if self.focused {
                            self.stamp = self.next_stamp();
                            self.show_news();
                        }
                    },
                    Some("window") => self.do_action(Action::NewWindow),
                    Some("palette") => self.open_palette(),
                    Some("web") => {
                        let url = it.next().unwrap_or("http://localhost:8000").to_string();
                        self.web_open(&url);
                    },
                    // External openers (on WSL, Windows): `open URL|path`, `opentext path`,
                    // `reveal path`, and `notify title|body`.
                    Some("open") => platform::open(&it.collect::<Vec<_>>().join(" ")),
                    Some("opentext") => platform::open_text(std::path::Path::new(&it.collect::<Vec<_>>().join(" "))),
                    Some("reveal") => platform::reveal(std::path::Path::new(&it.collect::<Vec<_>>().join(" "))),
                    Some("notify") => {
                        let text = it.collect::<Vec<_>>().join(" ");
                        let (title, body) = text.split_once('|').unwrap_or((&text, ""));
                        crate::notify::send(0, title, body);
                    },
                    Some("webkey") => {
                        let key = it.next().unwrap_or("").to_string();
                        self.bench_webkey(&key, it.next().unwrap_or(""));
                    },
                    Some("webclick") => {
                        let mut n = || it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
                        self.bench_webclick(n(), n());
                    },
                    Some("webstate") => self.bench_webstate(),
                    Some("webvisible") => self.bench_webvisible(),
                    Some("search") => {
                        self.open_search();
                        if let Some(s) = self.search.as_mut() {
                            s.query = it.collect::<Vec<_>>().join(" ");
                        }
                        self.update_search();
                    },
                    Some("searchstep") => self.search_step(Direction::Left),
                    Some("news") => self.agents_updated(newsglue::bench_news()),
                    Some("appupdate") => self.bench_appupdate(it.next().unwrap_or("available")),
                    Some("hoverupdate") => {
                        if let Some(r) = self.layout.bar.as_ref().map(|b| b.update).filter(|r| r.w > 0.0) {
                            let (cx, cy) = r.center();
                            self.mouse.outside = false;
                            self.on_mouse_move(cx, cy);
                        }
                    },
                    Some("notices") => {
                        // Sample notices, already entered and non-expiring, for screenshots:
                        // one finished, one waiting, and one failed. Rendered as in a focused
                        // window. Optional trailing text overrides the permission command.
                        let command = it.collect::<Vec<_>>().join(" ");
                        use crate::agents::Agent;
                        use crate::agentstatus::State;
                        self.focused = true;
                        let now = Instant::now();
                        let born = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
                        let until = now + Duration::from_secs(600);
                        let samples = [
                            (
                                Agent::Claude,
                                "Claude Code",
                                "midunotes",
                                "Run command? · Check linker, rust-lld, source sizes and profiles",
                                Some(("ld -v 2>&1 | head -2; ls \"$(rustc --print sysroot)/lib/rustlib/aarch64-apple-darwin/bin/\"", true)),
                                true,
                                State::Waiting,
                            ),
                            (
                                Agent::Claude,
                                "Claude Code",
                                "midunotes",
                                "¿Dónde quieres guardar las notas por defecto?",
                                Some(("Local · iCloud · Preguntar al abrir", false)),
                                false,
                                State::Waiting,
                            ),
                            (Agent::Codex, "Codex", "~/Dev/web", "Done in 57s", None, false, State::Done(true)),
                        ];
                        self.notices = samples
                            .into_iter()
                            .enumerate()
                            .map(|(i, (agent, name, place, text, detail, permission, state))| crate::smart::Notice {
                                pane: 9001 + i,
                                agent: Some(agent),
                                name: name.into(),
                                place: place.into(),
                                text: text.into(),
                                permission,
                                detail: detail.map(|(d, _)| d.into()),
                                detail_mono: detail.is_some_and(|(_, mono)| mono),
                                state,
                                until,
                                born,
                                synced: None,
                                slot: None,
                                news: None,
                                clipboard: None,
                            })
                            .collect();
                        if !command.is_empty() {
                            self.notices[0].detail = Some(command);
                        }
                    },
                    Some("mouse") => {
                        // Moves stored mouse position to (X, Y), in points.
                        let mut n = || it.next().and_then(|n| n.parse::<f32>().ok());
                        let (Some(x), Some(y)) = (n(), n()) else { continue };
                        let s = self.gfx.as_ref().map_or(1.0, |g| g.scale);
                        self.mouse.pos = (x * s, y * s);
                        self.mouse.outside = false;
                    },
                    Some("source") => {
                        if let (Some(id), Some(path)) = (self.focused_id(), it.next()) {
                            self.open_source(id, PathBuf::from(path), it.next().and_then(|n| n.parse().ok()));
                        }
                    },
                    Some("redo") => self.handle_menu(crate::menu::MenuAction::Redo),
                    Some("undo") => self.handle_menu(crate::menu::MenuAction::Undo),
                    Some("quit") => self.exit = true,
                    Some("hover") => {
                        let mut n = || it.next().and_then(|n| n.parse::<f32>().ok());
                        let (Some(x), Some(y)) = (n(), n()) else { continue };
                        let s = self.gfx.as_ref().map_or(1.0, |g| g.scale);
                        self.mouse.outside = false;
                        self.on_mouse_move(x * s, y * s);
                    },
                    Some(click @ ("click" | "rclick")) => {
                        // Left or right click at (X, Y), in points (without moving the real cursor).
                        let button = if click == "click" { MouseButton::Left } else { MouseButton::Right };
                        let mut n = || it.next().and_then(|n| n.parse::<f32>().ok());
                        let (Some(x), Some(y)) = (n(), n()) else { continue };
                        let s = self.gfx.as_ref().map_or(1.0, |g| g.scale);
                        self.mouse.outside = false;
                        self.on_mouse_move(x * s, y * s);
                        self.on_mouse_button(ElementState::Pressed, button);
                        self.on_mouse_button(ElementState::Released, button);
                    },
                    // Left-button drag from (X0, Y0) to (X1, Y1), in points.
                    Some("drag") => {
                        let v: Vec<f32> = it.filter_map(|n| n.parse().ok()).collect();
                        let [x0, y0, x1, y1] = v[..] else { continue };
                        let s = self.gfx.as_ref().map_or(1.0, |g| g.scale);
                        self.mouse.outside = false;
                        self.on_mouse_move(x0 * s, y0 * s);
                        self.on_mouse_button(ElementState::Pressed, MouseButton::Left);
                        self.on_mouse_move(x1 * s, y1 * s);
                        self.on_mouse_button(ElementState::Released, MouseButton::Left);
                    },
                    // Step-by-step drag for inspecting mid-drag states: `press X Y`, then `hover`
                    // as needed, then `release`.
                    Some("press") => {
                        let mut n = || it.next().and_then(|n| n.parse::<f32>().ok());
                        let (Some(x), Some(y)) = (n(), n()) else { continue };
                        let s = self.gfx.as_ref().map_or(1.0, |g| g.scale);
                        self.mouse.outside = false;
                        self.on_mouse_move(x * s, y * s);
                        self.on_mouse_button(ElementState::Pressed, MouseButton::Left);
                    },
                    Some("tabdrag") => {
                        let Some(i) = it.next().and_then(|n| n.parse::<usize>().ok()) else { continue };
                        let Some(h) = self.layout.bar.as_ref().and_then(|b| b.tabs.get(i)) else { continue };
                        let mut n = || it.next().and_then(|n| n.parse::<f32>().ok());
                        let (Some(x), Some(y)) = (n(), n()) else { continue };
                        let s = self.gfx.as_ref().map_or(1.0, |g| g.scale);
                        let (cx, cy) = h.pill.center();
                        self.on_mouse_move(cx, cy);
                        self.on_mouse_button(ElementState::Pressed, MouseButton::Left);
                        self.on_mouse_move(x * s, y * s);
                    },
                    Some("tabcancel") => {
                        self.finish_tab_drag(false);
                    },
                    Some("release") => self.on_mouse_button(ElementState::Released, MouseButton::Left),
                    // Held modifier keys for subsequent commands (`mods cmd`, bare `mods` releases).
                    Some("mods") => {
                        let mut m = ModifiersState::empty();
                        for k in it {
                            m |= match k {
                                "cmd" => ModifiersState::SUPER,
                                "alt" => ModifiersState::ALT,
                                "shift" => ModifiersState::SHIFT,
                                "ctrl" => ModifiersState::CONTROL,
                                _ => ModifiersState::empty(),
                            };
                        }
                        self.mods = m;
                    },
                    // Scroll wheel at current mouse position: `wheel DY` (points, trackpad-like)
                    // or `wheel DY lines` (mouse wheel notches).
                    Some("wheel") => {
                        let Some(dy) = it.next().and_then(|n| n.parse::<f32>().ok()) else { continue };
                        let s = self.gfx.as_ref().map_or(1.0, |g| g.scale);
                        let delta = if it.next() == Some("lines") {
                            MouseScrollDelta::LineDelta(0.0, dy)
                        } else {
                            MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, f64::from(dy * s)))
                        };
                        self.on_scroll(delta);
                    },
                    // Text for the focused input: home screen, sidebar search, or file being
                    // edited in the changes panel ("\\n" for newline).
                    Some("hometext") => {
                        let t = it.collect::<Vec<_>>().join(" ").replace("\\n", "\n");
                        if !self.diff_text(&t) && !self.sidebar_text(&t) {
                            self.home_text(&t);
                        }
                    },
                    // Composed text (dead keys, IME), and pasted text without using the clipboard.
                    Some("ime") => {
                        let t = it.collect::<Vec<_>>().join(" ");
                        self.commit_text(t);
                    },
                    Some("pastetext") => {
                        let t = it.collect::<Vec<_>>().join(" ").replace("\\n", "\n");
                        self.paste_from(&clipboard::Paste::Text(t));
                    },
                    // New tab with the home screen, in DIR if provided.
                    Some("session") => self.new_home_tab(it.next().map(PathBuf::from)),
                    Some("homesend") => {
                        if let Some(id) = self.home_focused() {
                            self.home_launch(id);
                        }
                    },
                    Some("cast") => {
                        use crate::keycast::Cast;
                        let cast = match (it.next(), it.next()) {
                            (Some("text"), Some(t)) => {
                                Cast::Text([t].into_iter().chain(it).collect::<Vec<_>>().join(" "))
                            },
                            (Some(k), None) => Cast::Keys(String::new(), k.into()),
                            (Some(m), Some(k)) => Cast::Keys(m.into(), k.into()),
                            _ => continue,
                        };
                        self.keycast.push(cast);
                    },
                    Some("shot") => {
                        if let (Some(g), Some(path)) = (&self.gfx, it.next()) {
                            bench::window_shot(&g.window, path);
                        }
                    },
                    // `shots PREFIX N MS`: N captures every MS on a background thread (`PREFIX_00.ppm`…)
                    // without blocking the event loop, to inspect transitions as rendered.
                    Some("shots") => {
                        let (prefix, n, ms) = (
                            it.next(),
                            it.next().and_then(|v| v.parse::<usize>().ok()),
                            it.next().and_then(|v| v.parse::<u64>().ok()),
                        );
                        let number = self.gfx.as_ref().and_then(|g| bench::window_number(&g.window));
                        if let (Some(prefix), Some(n), Some(ms), Some(number)) =
                            (prefix.map(str::to_string), n, ms, number)
                        {
                            std::thread::spawn(move || {
                                let start = Instant::now();
                                for i in 0..n {
                                    let due = start + Duration::from_millis(ms * i as u64);
                                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                                    if let Ok((w, h, rgb)) = bench::shot(number) {
                                        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
                                        out.extend_from_slice(&rgb);
                                        let _ = std::fs::write(format!("{prefix}_{i:02}.ppm"), out);
                                    }
                                }
                                let _ = std::fs::write(format!("{prefix}.done"), "");
                            });
                        }
                    },
                    Some("pixels") => {
                        if let Some(path) = it.next().map(str::to_string) {
                            self.occluded = false;
                            #[cfg(any(windows, target_os = "linux"))]
                            if let Some(g) = &mut self.gfx {
                                g.renderer.request_capture();
                            }
                            self.render(true);
                            if let Some(g) = &mut self.gfx {
                                let size = g.window.inner_size();
                                let px = g.renderer.read_pixels(size.width, size.height);
                                let mut out = format!("P6\n{} {}\n255\n", size.width, size.height).into_bytes();
                                for p in px.as_chunks::<4>().0 {
                                    out.extend_from_slice(&p[..3]);
                                }
                                let _ = std::fs::write(path, out);
                            }
                        }
                    },
                    // Toggle the top floating pane to/from pill mode (via its button in the app).
                    Some("sidebar") => self.toggle_sidebar(),
                    Some("pill") => {
                        if let Some(id) = self.layout.floats.last().map(|g| g.id) {
                            self.toggle_pill(id);
                        }
                    },
                    Some("do") => {
                        let a = match it.next() {
                            Some("newtab") => Action::NewTab,
                            Some("newspace") => Action::NewSpace,
                            Some("newsession") => Action::NewSession,
                            Some("closepane") => Action::ClosePane,
                            Some("closetab") => Action::CloseTab,
                            Some("reopen") => Action::ReopenClosed,
                            Some("split") => Action::SplitRight,
                            Some("splitdown") => Action::SplitDown,
                            Some("prefs") => Action::Preferences,
                            Some("agents") => Action::Agents,
                            Some("ports") => Action::Ports,
                            Some("procs") => Action::Procs,
                            Some("stats") => Action::Stats,
                            Some("remote") => Action::Remote,
                            Some("changes") => Action::Changes,
                            Some("files") => Action::Files,
                            Some("find") => Action::Find,
                            Some("searchagents") => Action::SearchAgents,
                            Some("theme") => Action::ToggleTheme,
                            Some("stream") => Action::ToggleStream,
                            Some("streamkeys") => Action::ToggleStreamKeys,
                            Some("zoomin") => Action::ZoomIn,
                            Some("maximize") => Action::MaximizePane,
                            Some("float") => Action::FloatPane,
                            Some("prevtab") => Action::PrevTab,
                            Some("nexttab") => Action::NextTab,
                            Some("selectall") => Action::SelectAll,
                            Some("queue") => Action::QueuePrompt,
                            // Any other action, by its name in `[keybindings]`.
                            Some(name) => match crate::keybindings::parse_binding(name) {
                                Some(crate::keybindings::Binding::Action(a)) => a,
                                _ => continue,
                            },
                            None => continue,
                        };
                        self.do_action(a);
                    },
                    Some("resize") => {
                        let n = it.next().and_then(|n| n.parse().ok()).unwrap_or(20);
                        BENCH_RESIZE.with(|c| c.set((n, Some(now))));
                    },
                    Some("size") => {
                        let mut n = || it.next().and_then(|n| n.parse::<f64>().ok());
                        if let (Some(g), Some(w), Some(h)) = (&self.gfx, n(), n()) {
                            let _ = g.window.request_inner_size(LogicalSize::new(w, h));
                        }
                    },
                    // Moves the window to another display (opens on the mouse's display).
                    Some("pos") => {
                        let mut n = || it.next().and_then(|n| n.parse::<f64>().ok());
                        if let (Some(g), Some(x), Some(y)) = (&self.gfx, n(), n()) {
                            g.window.set_outer_position(winit::dpi::LogicalPosition::new(x, y));
                        }
                    },
                    _ => {},
                }
            }
            self.redraw();
            if BENCH_RESIZE.with(|c| c.get()).0 == 0 {
                let _ = std::fs::write(dir.join("cmd-done"), b"");
            }
        }
        let (left, next) = BENCH_RESIZE.with(|c| c.get());
        if left > 0 && next.is_none_or(|t| now >= t) {
            let size = if left % 2 == 0 { LogicalSize::new(1400.0, 880.0) } else { LogicalSize::new(1512.0, 950.0) };
            if let Some(g) = &self.gfx {
                let _ = g.window.request_inner_size(size);
            }
            let t = now + Duration::from_millis(30);
            BENCH_RESIZE.with(|c| c.set((left - 1, Some(t))));
            if left == 1 {
                let _ = std::fs::write(dir.join("cmd-done"), b"");
            }
            return Some(t);
        }
        Some(if left > 0 { next.unwrap_or(now) } else { now + Duration::from_millis(100) })
    }
}
