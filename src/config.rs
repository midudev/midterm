//! Configuration (TOML) and themes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;

use alacritty_terminal::vte::ansi::Rgb;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Interface language: "en" or "es". Defaults to the system language. See `i18n`.
    pub language: String,
    /// Font family. Defaults to Hack on macOS and Linux, or Cascadia Mono and Consolas on Windows.
    pub font_family: Option<String>,
    /// Font size in points.
    pub font_size: f32,
    /// Line height multiplier (1.0 = font's own height).
    pub line_height: f32,
    /// Inner padding of each pane, in points.
    pub padding: f32,
    /// Scrollback lines per pane (memory is only allocated as lines are used).
    pub scrollback: usize,
    /// "dark" or "light" (Vercel's Geist: "Vercel Dark" / "Vercel Light").
    pub theme: String,
    /// Which Option key acts as Alt/Meta: "none", "left", "right", or "both".
    /// For Spanish keyboards "none" is recommended (Option types @ # | \ [ ] { } ~).
    pub option_as_alt: String,
    /// Shell to launch. Defaults to $SHELL.
    pub shell: Option<String>,
    /// Automatic zsh integration (command blocks).
    pub shell_integration: bool,
    /// "midterm": built-in prompt with chips (folder, git branch, and git status).
    /// "shell": your own prompt setup (starship, p10k…). Applied to new panes.
    pub prompt: String,
    /// Dim unfocused panes.
    pub dim_inactive_panes: bool,
    /// Automatically copy text on selection.
    pub copy_on_select: bool,
    /// Clipboard reads by terminal programs (`OSC 52`): "ask", "allow", or "deny".
    pub clipboard_read: String,
    /// ↑ at the prompt opens the history menu (requires zsh integration).
    pub history_menu: bool,
    /// Semitransparent history suggestion while typing; ⇥ or → accepts it (zsh).
    pub autosuggest: bool,
    /// File preview when hovering over a path.
    pub file_preview: bool,
    /// "block", "beam", or "underline".
    pub cursor_style: String,
    /// "theme": each theme's own color. Or a "#rrggbb" / "#rgb" color for all themes.
    pub cursor_color: String,
    /// Cursor blinks with a smooth fade (unless the program requests a steady cursor).
    pub cursor_blink: bool,
    /// UI animations. When false, none: no transitions, fades, hover effects, sliding titles,
    /// or window open animations (see `anim::off`); the cursor blinks without fading.
    /// Activity spinners still spin since they indicate live state.
    pub animations: bool,
    /// Notify (Dock bounce) when a long command finishes while the window is unfocused.
    pub notify_after_secs: f32,
    /// macOS notification when an agent (Claude Code…) needs you or finishes while the app is
    /// in the background. When the app is in front, the notification appears inside the window.
    pub agent_notifications: bool,
    /// Query agent accounts and quotas for the sidebar, independent of MCP and updates.
    pub agent_quotas: bool,
    /// Every few hours, in the background, each installed agent updates via its own command
    /// (`claude update`, `codex update`…). See `updates`.
    pub update_agents: bool,
    /// Check GitHub for new Midterm releases on startup and every few hours.
    pub check_updates: bool,
    /// Midterm tools for agents (see `mcp`): the socket and registering only with installed
    /// agents (`mcpsetup`).
    pub agent_tools: bool,
    /// The built-in browser (macOS) neither uses nor saves cookies and logins on disk.
    pub isolated_browser: bool,
    /// On quit, save windows (and their positions), tabs, panes, and visible terminal contents,
    /// restoring everything on launch; Claude Code conversations resume.
    pub restore_session: bool,
    /// Window background opacity (0.3–1.0).
    pub background_opacity: f32,
    /// Blur what is behind the window when the background is translucent.
    pub background_blur: bool,
    /// Stream mode, for videos and livestreams: masks secrets (API keys, .env values, private
    /// keys), uses `stream_font_size`, and shows pressed keys.
    pub stream_mode: bool,
    /// With stream mode, display pressed keys (the overlay at bottom center).
    pub stream_keys: bool,
    /// Text size in stream mode, in points (replaces `font_size`).
    pub stream_font_size: f32,
    /// Show the agent start screen on startup and new spaces; false opens a plain shell directly.
    pub start_screen: bool,
    /// Enable OpenType programming font ligatures (`->`, `=>`, `!=`, `===`…) when the font supports them.
    pub ligatures: bool,
    /// Terminal bell behavior: "none", "visual", or "sound".
    pub bell: String,
    /// Play system notification sound for desktop notifications.
    pub notification_sound: bool,
    /// Confirm before closing panes/tabs/windows: "never", "running", or "always".
    pub confirm_close: String,
    /// Ask confirmation before pasting multiple lines when bracketed paste is inactive.
    pub confirm_multiline_paste: bool,
    /// Global dropdown (Quake-style) window mode toggled by `quake_hotkey`.
    pub quake_mode: bool,
    /// Global hotkey to show/hide Midterm when `quake_mode = true` (e.g. "ctrl+`" or "alt+space").
    pub quake_hotkey: String,
    /// Screen height fraction (0.20–0.95) when `quake_mode = true`.
    pub quake_height: f32,
    /// Custom keybindings: `"cmd+shift+d" = "split_right"` (or `"none"` to unbind).
    pub keybindings: BTreeMap<String, String>,
    /// Reusable command/prompt snippets accessible from the command palette (`⌘P`).
    pub snippets: Vec<Snippet>,
    pub colors: ColorOverrides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Snippet {
    pub name: String,
    pub command: String,
    pub description: Option<String>,
    /// When true, executes immediately (appends Enter); when false, inserts without running.
    pub run: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ColorOverrides {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub cursor: Option<String>,
    pub selection: Option<String>,
    pub accent: Option<String>,
    /// 16 ANSI colors (normal 0‑7 + bright 8‑15).
    pub palette: Option<Vec<String>>,
}

/// System language if midterm supports it; otherwise English. Default when none is chosen.
fn system_language() -> &'static str {
    static LANG: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    LANG.get_or_init(|| language_of(crate::os::ui_locale().as_deref()))
}

/// Midterm language for a locale like `es_ES`, `es-419`, or `es_ES.UTF-8`.
fn language_of(locale: Option<&str>) -> &'static str {
    let locale = locale.and_then(|l| l.split(['.', '@']).next()).unwrap_or_default();
    crate::i18n::Lang::from_id(locale).id()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: system_language().into(),
            font_family: None,
            font_size: 13.0,
            line_height: 1.05,
            padding: 16.0,
            scrollback: 5_000,
            theme: "dark".into(),
            option_as_alt: "none".into(),
            shell: None,
            shell_integration: true,
            prompt: "midterm".into(),
            dim_inactive_panes: true,
            copy_on_select: false,
            clipboard_read: "ask".into(),
            history_menu: true,
            autosuggest: true,
            file_preview: true,
            cursor_style: "block".into(),
            cursor_color: "theme".into(),
            cursor_blink: true,
            animations: true,
            notify_after_secs: 10.0,
            agent_notifications: true,
            agent_quotas: true,
            update_agents: true,
            check_updates: true,
            agent_tools: true,
            isolated_browser: false,
            restore_session: true,
            background_opacity: 1.0,
            background_blur: false,
            stream_mode: false,
            stream_keys: true,
            stream_font_size: 18.0,
            start_screen: true,
            ligatures: true,
            bell: "none".into(),
            notification_sound: true,
            confirm_close: "never".into(),
            confirm_multiline_paste: true,
            quake_mode: false,
            quake_hotkey: "ctrl+`".into(),
            quake_height: 0.45,
            keybindings: BTreeMap::new(),
            snippets: Vec::new(),
            colors: ColorOverrides::default(),
        }
    }
}

const DEFAULT_CONFIG: &str = r##"# midterm — configuration
# Reloads automatically when the window regains focus.

language = "en"           # "en" (English) | "es" (Español)
# font_family = "Hack"         # bundled on macOS and Linux, Windows uses Cascadia Mono or Consolas
font_size = 13.0
line_height = 1.05        # with Hack, 1:2 cells (keeps the Claude Code logo and block glyphs in proportion)
padding = 16.0            # text margin in points (minimum 9), shared by the shell and agents
scrollback = 5000         # the main memory cost: ~24 bytes per cell
theme = "dark"            # "dark" | "light" (Vercel's Geist)
option_as_alt = "none"    # "none" | "left" | "right" | "both"
# shell = "/bin/zsh"
shell_integration = true  # command blocks in zsh and bash
prompt = "midterm"        # zsh: "midterm" for folder and git status, "shell" for your own prompt
dim_inactive_panes = true
copy_on_select = false
clipboard_read = "ask"    # "ask" | "allow" | "deny": whether terminal programs can read your clipboard via OSC 52
history_menu = true       # zsh: ↑ at the prompt opens the history menu
autosuggest = true        # zsh: history suggestions in new panes, accept with Tab or →
file_preview = true       # hover a path to preview it, click to enter the folder or open the file
cursor_style = "block"    # "block" | "beam" | "underline"
cursor_color = "theme"    # "theme": each theme's own | "#rrggbb" for every theme
cursor_blink = true       # smooth fade; stops after 30 s idle, programs can ask for a steady one
animations = true         # false: no transitions, fades, hover glow or sliding titles (spinners still spin); the cursor blinks without fading
notify_after_secs = 10.0
agent_notifications = true # notify when an agent needs you or finishes (in-window while midterm is in front)
agent_quotas = true       # show account quotas in the sidebar (agents may contact their providers)
update_agents = true      # let installed agents run their own update commands in the background
check_updates = true      # check GitHub on launch and every few hours for a new version of midterm
agent_tools = true        # register Midterm with local agents via MCP and allow access to other panes and, on macOS, the built-in browser
isolated_browser = false  # macOS: the built-in browser starts without saved cookies or logins and forgets new ones when its last pane closes
restore_session = true    # on quit, keep windows, tabs, panes and their scrollback; Claude Code conversations resume
background_opacity = 1.0  # 0.3–1.0; below 1 the window is translucent
background_blur = false   # macOS: blur behind the window (with opacity < 1)
stream_mode = false       # mask recognized secret patterns, enlarge text and show keystrokes according to stream_keys
stream_keys = true        # with stream_mode: show the keys you press at the bottom of the window
stream_font_size = 18.0   # text size while stream_mode is on
start_screen = true       # show agent launcher on launch and new spaces; false opens a shell directly
ligatures = true          # font ligatures (->, =>, !=, ===) when supported by the chosen font
bell = "none"             # "none" | "visual" | "sound"
notification_sound = true # play sound in desktop notifications
confirm_close = "never"   # "never" | "running" | "always"
confirm_multiline_paste = true # confirm pasting multiple lines without bracketed paste
quake_mode = false        # global dropdown mode toggled by quake_hotkey
quake_hotkey = "ctrl+`"   # global shortcut when quake_mode = true
quake_height = 0.45       # dropdown height fraction (0.20–0.95)
# Themes: "system", "dark", "light", "dracula", "nord", "one-dark", "tokyo-night",
#         "catppuccin-mocha", "catppuccin-latte", "gruvbox-dark", "gruvbox-light",
#         "rose-pine", "rose-pine-dawn", "kanagawa", "solarized-dark", "solarized-light",
#         "monokai-pro", "everforest-dark", "ayu-dark", "github-dark", "github-light",
#         or custom theme files in ~/.config/midterm/themes/.

# [keybindings]           # custom shortcuts (or "none" to unbind)
# "cmd+shift+h" = "focus_left"
# "cmd+shift+l" = "focus_right"

# [[snippets]]            # reusable commands or prompts in ⌘P
# name = "Git status"
# command = "git status -sb"
# run = true

# [colors]                # on top of the Geist theme; default «Vercel Dark»
# background = "#000000"
# foreground = "#ededed"
# selection = "#2e2e2e"
# accent = "#52a9ff"
# palette = ["#1a1a1a", "#e5484d", "#63c174", "#f1a10d", "#52a9ff", "#bf7af0", "#0ac5b3", "#a0a0a0",
#            "#8f8f8f", "#fe7573", "#83e293", "#ffc983", "#97c9fe", "#d7a4ff", "#4be6d3", "#ffffff"]
"##;

/// First edit from Preferences and manual opening create the same template, using the language
/// currently being displayed.
pub fn default_text() -> String {
    template(system_language())
}

fn template(language: &str) -> String {
    let text = DEFAULT_CONFIG.replacen("language = \"en\"", &format!("language = \"{language}\""), 1);
    #[cfg(windows)]
    return text
        .replace(
            "# shell = \"/bin/zsh\"",
            "# shell = \"pwsh\"  # powershell, cmd, git-bash, wsl, wsl:Ubuntu or an absolute .exe path",
        )
        .replace("command blocks in zsh and bash", "command blocks in PowerShell and Git Bash");
    #[cfg(unix)]
    text
}

pub fn config_dir() -> PathBuf {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return x.join("midterm");
    }
    #[cfg(windows)]
    return platform::config_dir();
    #[cfg(unix)]
    home_dir().join(".config").join("midterm")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Midterm data in `~/Library/Application Support/midterm` on macOS,
/// `~/.local/share/midterm` (XDG) on Linux, and `%LOCALAPPDATA%\midterm` on Windows.
pub fn data_dir() -> PathBuf {
    platform::data_dir()
}

pub fn home_dir() -> PathBuf {
    platform::home_dir()
}

pub fn config_mtime() -> Option<SystemTime> {
    std::fs::metadata(config_path()).and_then(|m| m.modified()).ok()
}

const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

/// Startup and Preferences read the file on the UI thread.
pub fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::{ErrorKind, Read};
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let f = match options.open(path) {
        // A broken symlink to dotfiles is not a fresh profile. Do not reset default permissions.
        Err(e) if e.kind() == ErrorKind::NotFound && path.is_symlink() => {
            return Err(std::io::Error::new(ErrorKind::InvalidData, "missing symlink target"));
        },
        other => other?,
    };
    let meta = f.metadata()?;
    if !meta.is_file() || meta.len() > MAX_CONFIG_BYTES {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    f.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(text)
}

/// Never expose an empty TOML while background agents are reading it.
/// If the user symlinks their dotfiles, replace the target rather than the symlink.
pub(crate) fn replace_text(path: &std::path::Path, previous: Option<&str>, new: &str) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write};
    if new.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ErrorKind::InvalidData.into());
    }
    let target = if previous.is_some() { path.canonicalize()? } else { path.to_owned() };
    let dir = target.parent().ok_or(ErrorKind::InvalidInput)?;
    crate::os::private_dir().create(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(new.as_bytes())?;
    if let Some(original) = previous {
        let permissions = target.metadata()?.permissions();
        if permissions.readonly() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        tmp.as_file().set_permissions(permissions)?;
        #[cfg(windows)]
        let tmp = tmp.into_temp_path();
        if path.canonicalize()? != target || read_text(&target)? != original {
            return Err(ErrorKind::WouldBlock.into());
        }
        tmp.persist(target)?;
    } else {
        tmp.into_temp_path().persist_noclobber(target)?;
    }
    Ok(())
}

/// At 9 pt the first column aligns under the header icon.
pub const MIN_PADDING: f32 = 9.0;

impl Config {
    /// Text margin in pixels. Independent of the running process so detecting an agent
    /// does not resize the PTY or reflow lines already on screen.
    pub fn grid_pad(&self, scale: f32) -> f32 {
        (self.padding * scale).round()
    }

    /// Uses defaults if the file does not exist. An error must not re-enable
    /// integrations the user may have disabled.
    pub fn load() -> (Config, Option<String>) {
        Self::from_file(read_text(&config_path()))
    }

    fn from_file(file: std::io::Result<String>) -> (Config, Option<String>) {
        let fallback = |error| {
            let cfg = Config {
                update_agents: false,
                agent_tools: false,
                check_updates: false,
                restore_session: false,
                agent_notifications: false,
                agent_quotas: false,
                ..Config::default()
            };
            (cfg, Some(format!("config.toml: {error}")))
        };
        match file {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(cfg) => (cfg.sanitized(), None),
                Err(e) => fallback(e.message().to_string()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => fallback(e.to_string()),
        }
    }

    /// Creates the file with default values if it does not exist.
    pub fn ensure_file() -> PathBuf {
        let path = config_path();
        if !path.exists() {
            let _ = replace_text(&path, None, &default_text());
        }
        path
    }

    /// Text size without ⌘+ / ⌘- zoom: uses stream mode size when active.
    pub fn text_size(&self) -> f32 {
        if self.stream_mode {
            self.stream_font_size
        } else {
            self.font_size
        }
    }

    /// Whether pressed keys are displayed: stream mode with `stream_keys`.
    pub fn show_keys(&self) -> bool {
        self.stream_mode && self.stream_keys
    }

    fn sanitized(mut self) -> Self {
        self.font_size = if self.font_size.is_nan() { 13.0 } else { self.font_size.clamp(6.0, 72.0) };
        self.stream_font_size =
            if self.stream_font_size.is_nan() { 18.0 } else { self.stream_font_size.clamp(6.0, 72.0) };
        self.line_height = if self.line_height.is_nan() { 1.05 } else { self.line_height.clamp(0.8, 3.0) };
        self.padding = if self.padding.is_nan() { MIN_PADDING } else { self.padding.clamp(MIN_PADDING, 80.0) };
        self.scrollback = self.scrollback.min(200_000);
        self.background_opacity =
            if self.background_opacity.is_nan() { 1.0 } else { self.background_opacity.clamp(0.3, 1.0) };
        self.quake_height = if self.quake_height.is_nan() { 0.45 } else { self.quake_height.clamp(0.2, 0.95) };
        if self.shell.as_deref().is_some_and(|s| s.trim().is_empty()) {
            self.shell = None;
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color(pub [f32; 4]);

impl Color {
    pub fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
    }

    /// "#rrggbb" or the short form "#rgb".
    pub fn hex(s: &str) -> Option<Color> {
        let s = s.trim().trim_start_matches('#');
        let long: String;
        let s = match s.len() {
            6 => s,
            3 => {
                long = s.chars().flat_map(|c| [c, c]).collect();
                &long
            },
            _ => return None,
        };
        let v = u32::from_str_radix(s, 16).ok()?;
        Some(Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
    }

    /// Relative luminance (WCAG).
    fn luminance(self) -> f32 {
        let l = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * l(self.0[0]) + 0.7152 * l(self.0[1]) + 0.0722 * l(self.0[2])
    }

    /// Contrast ratio (WCAG), from 1 to 21.
    fn contrast(self, other: Color) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    pub fn from_rgb(c: Rgb) -> Color {
        Color::rgb(c.r, c.g, c.b)
    }

    pub fn to_rgb(self) -> Rgb {
        let f = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Rgb { r: f(self.0[0]), g: f(self.0[1]), b: f(self.0[2]) }
    }

    pub fn alpha(self, a: f32) -> Color {
        Color([self.0[0], self.0[1], self.0[2], self.0[3] * a])
    }

    pub fn mix(self, other: Color, t: f32) -> Color {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Color([m(self.0[0], other.0[0]), m(self.0[1], other.0[1]), m(self.0[2], other.0[2]), m(self.0[3], other.0[3])])
    }
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub bg: Color,
    pub fg: Color,
    pub cursor: Color,
    pub cursor_text: Color,
    pub selection: Color,
    pub ansi: [Color; 16],
    // UI
    pub chrome: Color,
    pub chrome_hover: Color,
    pub border: Color,
    pub muted: Color,
    pub accent: Color,
    pub error: Color,
    pub success: Color,
    pub search_match: Color,
    pub search_current: Color,
    pub dark: bool,
}

impl Theme {
    pub fn from_config(cfg: &Config) -> Theme {
        let mut t = crate::themes::base(&cfg.theme);
        let o = &cfg.colors;
        if let Some(c) = o.background.as_deref().and_then(Color::hex) {
            t.bg = c;
            t.chrome = c;
            t.cursor_text = c;
        }
        if let Some(c) = o.foreground.as_deref().and_then(Color::hex) {
            t.fg = c;
        }
        // `cursor_color` takes precedence over `[colors] cursor` (which is still accepted).
        let cursor = Some(cfg.cursor_color.as_str()).filter(|c| !c.trim().eq_ignore_ascii_case("theme"));
        if let Some(c) = cursor.or(o.cursor.as_deref()).and_then(Color::hex) {
            t.cursor = c;
            // Text under a block cursor: theme background or foreground, whichever contrasts better.
            t.cursor_text = if c.contrast(t.bg) >= c.contrast(t.fg) { t.bg } else { t.fg };
        }
        if let Some(c) = o.selection.as_deref().and_then(Color::hex) {
            t.selection = c;
        }
        if let Some(c) = o.accent.as_deref().and_then(Color::hex) {
            t.accent = c;
        }
        if let Some(p) = &o.palette {
            for (i, s) in p.iter().take(16).enumerate() {
                if let Some(c) = Color::hex(s) {
                    t.ansi[i] = c;
                }
            }
        }
        t
    }

    /// Border for selected items: the active tab and the focused card share the same color.
    pub fn selected_border(&self) -> Color {
        self.border.mix(self.fg, 0.35)
    }

    /// Geist — "Vercel Dark" (https://vercel.com/geist/terminal).
    pub fn dark() -> Theme {
        let h = |s| Color::hex(s).unwrap();
        Theme {
            bg: h("#000000"),
            fg: h("#ededed"),
            cursor: h("#0099ff"),
            cursor_text: h("#000000"),
            selection: h("#2e2e2e"),
            ansi: [
                h("#1a1a1a"),
                h("#e5484d"),
                h("#63c174"),
                h("#f1a10d"),
                h("#52a9ff"),
                h("#bf7af0"),
                h("#0ac5b3"),
                h("#a0a0a0"),
                h("#8f8f8f"),
                h("#fe7573"),
                h("#83e293"),
                h("#ffc983"),
                h("#97c9fe"),
                h("#d7a4ff"),
                h("#4be6d3"),
                h("#ffffff"),
            ],
            chrome: h("#000000"),
            chrome_hover: h("#1a1a1a"),
            border: h("#1f1f1f"),
            muted: h("#8f8f8f"),
            accent: h("#52a9ff"),
            error: h("#e5484d"),
            success: h("#63c174"),
            search_match: h("#543805"),
            search_current: h("#f1a10d"),
            dark: true,
        }
    }

    /// Geist — "Vercel Light" (https://vercel.com/geist/terminal).
    pub fn light() -> Theme {
        let h = |s| Color::hex(s).unwrap();
        Theme {
            bg: h("#fbfbfa"),
            fg: h("#24292f"),
            cursor: h("#24292f"),
            cursor_text: h("#fbfbfa"),
            selection: h("#dce3ec"),
            ansi: [
                h("#24292f"),
                h("#cf2f36"),
                h("#18703a"),
                h("#8a5300"),
                h("#1a5fb4"),
                h("#7e3ab8"),
                h("#0b7268"),
                h("#4f5359"),
                h("#656a70"),
                h("#a8242b"),
                h("#0f5a2c"),
                h("#6b3f00"),
                h("#124a8c"),
                h("#622a92"),
                h("#085a52"),
                h("#171717"),
            ],
            chrome: h("#fbfbfa"),
            chrome_hover: h("#f0f0ef"),
            border: h("#e6e6e4"),
            muted: h("#656a70"),
            accent: h("#1a5fb4"),
            error: h("#cf2f36"),
            success: h("#18703a"),
            search_match: h("#ffe9a8"),
            search_current: h("#f1a10d"),
            dark: false,
        }
    }

    /// Color from the 256-color palette (without OSC 4 overrides).
    pub fn indexed(&self, i: u8) -> Color {
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let idx = i - 16;
                let v = |x: u8| if x == 0 { 0 } else { x * 40 + 55 };
                Color::rgb(v(idx / 36), v((idx / 6) % 6), v(idx % 6))
            },
            _ => {
                let g = 8 + (i - 232) * 10;
                Color::rgb(g, g, g)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses() {
        let text = default_text();
        let cfg: Config = toml::from_str(&text).unwrap();
        assert_eq!(text.contains("# shell = \"pwsh\""), cfg!(windows));
        assert_eq!(text.contains("# shell = \"/bin/zsh\""), cfg!(unix));
        assert_eq!(cfg.font_size, 13.0);
        assert!(cfg.shell_integration);
        assert!(cfg.update_agents && cfg.agent_tools && cfg.agent_quotas && cfg.check_updates);
    }

    #[test]
    fn the_system_language_is_used_until_one_is_chosen() {
        for (locale, lang) in [
            (Some("es_ES"), "es"),
            (Some("es-419"), "es"),
            (Some("es_MX.UTF-8"), "es"),
            (Some("es"), "es"),
            (Some("en_ES"), "en"),
            (Some("fr_FR"), "en"),
            (Some("est_EE"), "en"),
            (Some("C.UTF-8"), "en"),
            (Some(""), "en"),
            (None, "en"),
        ] {
            assert_eq!(language_of(locale), lang, "{locale:?}");
        }
        for lang in ["en", "es"] {
            // The written template pins the active language, and the chosen value overrides the system.
            let (cfg, err) = Config::from_file(Ok(template(lang)));
            assert!(err.is_none());
            assert_eq!(cfg.language, lang);
            let (cfg, _) = Config::from_file(Ok(format!("language = \"{lang}\"")));
            assert_eq!(cfg.language, lang);
        }
        assert_eq!(Config::from_file(Ok("font_size = 14.0".into())).0.language, system_language());
    }

    #[test]
    fn agent_settings_default_on_and_respect_individual_choices() {
        for (text, tools, updates) in [
            ("", true, true),
            ("agent_tools = false", false, true),
            ("update_agents = false", true, false),
            ("agent_tools = false\nupdate_agents = false", false, false),
        ] {
            let (cfg, err) = Config::from_file(Ok(text.into()));
            assert!(err.is_none());
            assert_eq!((cfg.agent_tools, cfg.update_agents), (tools, updates));
            assert!(cfg.agent_quotas);
        }
        let (cfg, err) = Config::from_file(Ok("agent_quotas = false".into()));
        assert!(err.is_none() && !cfg.agent_quotas && cfg.agent_tools && cfg.update_agents);
        let (cfg, err) = Config::from_file(Err(std::io::ErrorKind::NotFound.into()));
        assert!(err.is_none() && cfg.agent_tools && cfg.update_agents && cfg.check_updates);
    }

    #[test]
    #[cfg(unix)]
    fn broken_dotfile_link_is_not_a_new_profile() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dotfile");
        let path = dir.path().join("config.toml");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let (cfg, err) = Config::from_file(read_text(&path));
        assert!(err.is_some());
        assert!(!cfg.agent_tools && !cfg.agent_quotas && !cfg.update_agents && !cfg.check_updates);
        std::fs::write(&target, "update_agents = false\n").unwrap();
        let (cfg, err) = Config::from_file(read_text(&path));
        assert!(err.is_none());
        assert!(cfg.agent_tools && !cfg.update_agents);
    }

    #[test]
    fn refuses_writes_that_would_make_the_config_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "update_agents = false\n";
        replace_text(&path, None, original).unwrap();
        let large = "#".repeat(MAX_CONFIG_BYTES as usize + 1);
        assert!(replace_text(&path, Some(original), &large).is_err());
        assert_eq!(read_text(&path).unwrap(), original);
    }

    #[test]
    fn oversized_config_does_not_restore_default_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::File::create(&path).unwrap().set_len(4 * 1024 * 1024 + 1).unwrap();
        let (cfg, err) = Config::from_file(read_text(&path));
        assert!(err.is_some());
        assert!(!cfg.agent_tools && !cfg.agent_quotas && !cfg.update_agents);
    }

    #[test]
    fn broken_config_does_not_start_integrations() {
        for file in [Ok("update_agents = false\n[".into()), Err(std::io::ErrorKind::PermissionDenied.into())] {
            let (cfg, err) = Config::from_file(file);
            assert!(err.is_some());
            assert!(!cfg.agent_tools && !cfg.update_agents && !cfg.check_updates && !cfg.restore_session);
            assert!(!cfg.agent_quotas);
        }
    }

    #[test]
    fn invalid_font_metrics_never_reach_the_renderer() {
        let cfg: Config = toml::from_str("font_size = nan\nline_height = nan").unwrap();
        let cfg = cfg.sanitized();
        assert_eq!(cfg.font_size, Config::default().font_size);
        assert_eq!(cfg.line_height, Config::default().line_height);
    }

    #[test]
    fn legacy_zero_padding_keeps_the_text_margin() {
        let cfg: Config = toml::from_str("padding = 0.0").unwrap();
        let cfg = cfg.sanitized();
        assert_eq!(cfg.padding, 9.0);
        assert_eq!(cfg.grid_pad(2.0), 18.0);
        assert_eq!(Config::default().grid_pad(1.5), 24.0);
    }

    #[test]
    fn default_theme_is_geist() {
        let d = Theme::from_config(&Config::default());
        assert!(d.dark);
        assert_eq!(d.bg.to_rgb(), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(d.ansi[4].to_rgb(), Color::hex("#52a9ff").unwrap().to_rgb());
        assert_eq!(d.cursor.to_rgb(), Rgb { r: 0, g: 0x99, b: 0xff });
        let l = Theme::light();
        assert_eq!(l.cursor.to_rgb(), Color::hex("#24292f").unwrap().to_rgb());
        assert_eq!(l.bg.to_rgb(), Color::hex("#fbfbfa").unwrap().to_rgb());
        assert_eq!(l.ansi[1].to_rgb(), Color::hex("#cf2f36").unwrap().to_rgb());
    }

    #[test]
    fn cursor_color_per_theme_or_custom() {
        let with = |theme: &str, cursor: &str| {
            Theme::from_config(&Config { theme: theme.into(), cursor_color: cursor.into(), ..Config::default() })
        };
        // "theme": each theme uses its own.
        assert_eq!(with("dark", "theme").cursor.to_rgb(), Color::hex("#0099ff").unwrap().to_rgb());
        assert_eq!(with("nord", "theme").cursor.to_rgb(), Color::hex("#d8dee9").unwrap().to_rgb());
        assert_eq!(with("light", "theme").cursor.to_rgb(), Color::hex("#24292f").unwrap().to_rgb());
        // A custom color applies to every theme, including short hex form.
        let pink = with("nord", "#f0f");
        assert_eq!(pink.cursor.to_rgb(), Rgb { r: 255, g: 0, b: 255 });
        // White on the light theme: block cursor text switches to the dark foreground.
        let white = with("light", "#ffffff");
        assert_eq!(white.cursor_text.to_rgb(), white.fg.to_rgb());
        assert_eq!(with("dark", "#ffffff").cursor_text.to_rgb(), Rgb { r: 0, g: 0, b: 0 });
        // A non-color value is ignored.
        assert_eq!(with("dark", "azul").cursor.to_rgb(), Color::hex("#0099ff").unwrap().to_rgb());
        // `[colors] cursor` still works when `cursor_color` is "theme".
        let mut cfg = Config::default();
        cfg.colors.cursor = Some("#00ff00".into());
        assert_eq!(Theme::from_config(&cfg).cursor.to_rgb(), Rgb { r: 0, g: 255, b: 0 });
        assert!(Color::hex("#0099f").is_none() && Color::hex("#ñññ").is_none());
    }

    #[test]
    fn palette_256() {
        let t = Theme::dark();
        assert_eq!(t.indexed(16).to_rgb(), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(t.indexed(231).to_rgb(), Rgb { r: 255, g: 255, b: 255 });
        assert_eq!(t.indexed(232).to_rgb(), Rgb { r: 8, g: 8, b: 8 });
    }
}
