//! Preferences (⌘,): an in-window panel to pick theme, font, size…
//!
//! Each change applies immediately and is saved to config.toml by touching only that
//! option's line, preserving comments and the rest of the file.

use crate::config::{self, Color, Config};
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, tf, Lang, S};
use crate::layout::Rect;
use crate::palette::Fuzzy;
use crate::renderer::L_TOP;
use crate::themes;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Language,
    StartScreen,
    CheckUpdates,
    Theme,
    Font,
    FontSize,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Ligatures,
    LineHeight,
    Padding,
    Cursor,
    CursorColor,
    CursorBlink,
    Animations,
    Opacity,
    Blur,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    QuakeMode,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    QuakeHeight,
    Prompt,
    Shell,
    Scrollback,
    OptionAsAlt,
    CopyOnSelect,
    ClipboardRead,
    DimInactive,
    HistoryMenu,
    Autosuggest,
    FilePreview,
    Bell,
    Notify,
    AgentNotify,
    NotificationSound,
    ConfirmClose,
    ConfirmPaste,
    AgentQuotas,
    AgentTools,
    /// Only listed on macOS, the only system with a built-in browser.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    IsolatedBrowser,
    UpdateAgents,
    RestoreSession,
    StreamMode,
    StreamKeys,
    StreamFontSize,
    OpenFile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Many options: ↩ opens a searchable list.
    List,
    Number,
    Choice,
    Toggle,
    Button,
}

enum Entry {
    Section(S),
    Field(Field),
}

const ENTRIES: &[Entry] = &[
    Entry::Section(S::SecGeneral),
    Entry::Field(Field::Language),
    Entry::Field(Field::StartScreen),
    Entry::Field(Field::CheckUpdates),
    #[cfg(target_os = "macos")]
    Entry::Field(Field::QuakeMode),
    #[cfg(target_os = "macos")]
    Entry::Field(Field::QuakeHeight),
    Entry::Section(S::SecAppearance),
    Entry::Field(Field::Theme),
    Entry::Field(Field::Font),
    Entry::Field(Field::FontSize),
    #[cfg(target_os = "macos")]
    Entry::Field(Field::Ligatures),
    Entry::Field(Field::LineHeight),
    Entry::Field(Field::Padding),
    Entry::Field(Field::Cursor),
    Entry::Field(Field::CursorColor),
    Entry::Field(Field::CursorBlink),
    Entry::Field(Field::Opacity),
    Entry::Field(Field::Blur),
    Entry::Field(Field::Animations),
    Entry::Section(S::SecTerminal),
    Entry::Field(Field::Prompt),
    Entry::Field(Field::Shell),
    Entry::Field(Field::Scrollback),
    Entry::Field(Field::OptionAsAlt),
    Entry::Field(Field::CopyOnSelect),
    Entry::Field(Field::ClipboardRead),
    Entry::Field(Field::DimInactive),
    Entry::Field(Field::HistoryMenu),
    Entry::Field(Field::Autosuggest),
    Entry::Field(Field::FilePreview),
    Entry::Field(Field::Bell),
    Entry::Field(Field::Notify),
    Entry::Field(Field::AgentNotify),
    Entry::Field(Field::NotificationSound),
    Entry::Field(Field::ConfirmClose),
    Entry::Field(Field::ConfirmPaste),
    Entry::Field(Field::AgentQuotas),
    Entry::Field(Field::AgentTools),
    #[cfg(target_os = "macos")]
    Entry::Field(Field::IsolatedBrowser),
    Entry::Field(Field::UpdateAgents),
    Entry::Field(Field::RestoreSession),
    Entry::Section(S::SecStream),
    Entry::Field(Field::StreamMode),
    Entry::Field(Field::StreamKeys),
    Entry::Field(Field::StreamFontSize),
    Entry::Section(S::SecAdvanced),
    Entry::Field(Field::OpenFile),
];

const CURSORS: &[(&str, S)] = &[("block", S::CursorBlock), ("beam", S::CursorBeam), ("underline", S::CursorUnderline)];
/// "theme" uses each theme's own color; the rest apply to all themes.
const CURSOR_COLORS: &[(&str, S)] = &[
    ("theme", S::ColorTheme),
    ("#0099ff", S::ColorBlue),
    ("#06b6d4", S::ColorCyan),
    ("#22c55e", S::ColorGreen),
    ("#facc15", S::ColorYellow),
    ("#f97316", S::ColorOrange),
    ("#ef4444", S::ColorRed),
    ("#ec4899", S::ColorPink),
    ("#a855f7", S::ColorPurple),
    ("#ffffff", S::ColorWhite),
];
const OPTION_ALT: &[(&str, S)] =
    &[("none", S::AltNone), ("left", S::AltLeft), ("right", S::AltRight), ("both", S::AltBoth)];
const CLIPBOARD_READ: &[(&str, S)] =
    &[("ask", S::ClipboardReadAsk), ("allow", S::ClipboardReadAllow), ("deny", S::ClipboardReadDeny)];
const PROMPTS: &[(&str, S)] = &[("midterm", S::PromptMidterm), ("shell", S::PromptShell)];
const BELLS: &[(&str, S)] = &[("none", S::BellNone), ("visual", S::BellVisual), ("sound", S::BellSound)];
const CONFIRM_CLOSE: &[(&str, S)] =
    &[("never", S::ConfirmNever), ("running", S::ConfirmRunning), ("always", S::ConfirmAlways)];
#[cfg(unix)]
const SHELLS: &[(&str, &str)] = &[
    ("", ""),
    ("/bin/zsh", "zsh"),
    ("/bin/bash", "bash"),
    ("/opt/homebrew/bin/fish", "fish"),
    ("/usr/bin/fish", "fish"),
];
#[cfg(windows)]
const SHELLS: &[(&str, &str)] = &[
    ("", ""),
    ("pwsh", "PowerShell 7"),
    ("powershell", "Windows PowerShell"),
    ("git-bash", "Git Bash"),
    ("cmd", "CMD"),
    ("wsl", "WSL"),
];
const SCROLLBACK: &[usize] = &[1_000, 2_000, 5_000, 10_000, 20_000, 50_000, 100_000];
const NOTIFY: &[f32] = &[3.0, 5.0, 10.0, 30.0, 60.0, f32::INFINITY];

impl Field {
    fn kind(self) -> Kind {
        match self {
            Field::Theme | Field::Font => Kind::List,
            Field::FontSize
            | Field::LineHeight
            | Field::Padding
            | Field::Opacity
            | Field::QuakeHeight
            | Field::StreamFontSize => Kind::Number,
            Field::Language
            | Field::Prompt
            | Field::Shell
            | Field::Cursor
            | Field::CursorColor
            | Field::Scrollback
            | Field::OptionAsAlt
            | Field::ClipboardRead
            | Field::Bell
            | Field::ConfirmClose
            | Field::Notify => Kind::Choice,
            Field::StartScreen
            | Field::Ligatures
            | Field::QuakeMode
            | Field::CursorBlink
            | Field::Animations
            | Field::Blur
            | Field::CopyOnSelect
            | Field::DimInactive
            | Field::HistoryMenu
            | Field::Autosuggest
            | Field::FilePreview
            | Field::AgentNotify
            | Field::NotificationSound
            | Field::ConfirmPaste
            | Field::AgentQuotas
            | Field::AgentTools
            | Field::IsolatedBrowser
            | Field::UpdateAgents
            | Field::CheckUpdates
            | Field::RestoreSession
            | Field::StreamMode
            | Field::StreamKeys => Kind::Toggle,
            Field::OpenFile => Kind::Button,
        }
    }

    fn label(self) -> &'static str {
        t(match self {
            Field::Language => S::FieldLanguage,
            Field::StartScreen => S::FieldStartScreen,
            Field::Theme => S::FieldTheme,
            Field::Font => S::FieldFont,
            Field::FontSize => S::FieldFontSize,
            Field::Ligatures => S::FieldLigatures,
            Field::LineHeight => S::FieldLineHeight,
            Field::Padding => S::FieldPadding,
            Field::Cursor => S::FieldCursor,
            Field::CursorColor => S::FieldCursorColor,
            Field::CursorBlink => S::FieldCursorBlink,
            Field::Animations => S::FieldAnimations,
            Field::Opacity => S::FieldOpacity,
            Field::Blur => S::FieldBlur,
            Field::QuakeMode => S::FieldQuakeMode,
            Field::QuakeHeight => S::FieldQuakeHeight,
            Field::Prompt => S::FieldPrompt,
            Field::Shell => S::FieldShell,
            Field::Scrollback => S::FieldScrollback,
            Field::OptionAsAlt => S::FieldOptionAsAlt,
            Field::CopyOnSelect => S::FieldCopyOnSelect,
            Field::ClipboardRead => S::FieldClipboardRead,
            Field::DimInactive => S::FieldDimInactive,
            Field::HistoryMenu => S::FieldHistoryMenu,
            Field::Autosuggest => S::FieldAutosuggest,
            Field::FilePreview => S::FieldFilePreview,
            Field::Bell => S::FieldBell,
            Field::Notify => S::FieldNotify,
            Field::AgentNotify => S::FieldAgentNotify,
            Field::NotificationSound => S::FieldNotificationSound,
            Field::ConfirmClose => S::FieldConfirmClose,
            Field::ConfirmPaste => S::FieldConfirmPaste,
            Field::AgentQuotas => S::FieldAgentQuotas,
            Field::AgentTools => S::FieldAgentTools,
            Field::IsolatedBrowser => S::FieldIsolatedBrowser,
            Field::UpdateAgents => S::FieldUpdateAgents,
            Field::CheckUpdates => S::FieldCheckUpdates,
            Field::RestoreSession => S::FieldRestoreSession,
            Field::StreamMode => S::FieldStreamMode,
            Field::StreamKeys => S::FieldStreamKeys,
            Field::StreamFontSize => S::FieldStreamFontSize,
            Field::OpenFile => S::FieldOpenFile,
        })
    }

    fn help(self) -> &'static str {
        t(match self {
            Field::Language => S::HelpLanguage,
            Field::StartScreen => S::HelpStartScreen,
            Field::Theme => S::HelpTheme,
            Field::Font => S::HelpFont,
            Field::FontSize => S::HelpFontSize,
            Field::Ligatures => S::HelpLigatures,
            Field::LineHeight => S::HelpLineHeight,
            Field::Padding => S::HelpPadding,
            Field::Cursor => S::HelpCursor,
            Field::CursorColor => S::HelpCursorColor,
            Field::CursorBlink => S::HelpCursorBlink,
            Field::Animations => S::HelpAnimations,
            Field::Opacity => S::HelpOpacity,
            Field::Blur => S::HelpBlur,
            Field::QuakeMode => S::HelpQuakeMode,
            Field::QuakeHeight => S::HelpQuakeHeight,
            Field::Prompt => S::HelpPrompt,
            Field::Shell => S::HelpShell,
            Field::Scrollback => S::HelpScrollback,
            Field::OptionAsAlt => S::HelpOptionAsAlt,
            Field::CopyOnSelect => S::HelpCopyOnSelect,
            Field::ClipboardRead => S::HelpClipboardRead,
            Field::DimInactive => S::HelpDimInactive,
            Field::HistoryMenu => S::HelpHistoryMenu,
            Field::Autosuggest => S::HelpAutosuggest,
            Field::FilePreview => S::HelpFilePreview,
            Field::Bell => S::HelpBell,
            Field::Notify => S::HelpNotify,
            Field::AgentNotify => S::HelpAgentNotify,
            Field::NotificationSound => S::HelpNotificationSound,
            Field::ConfirmClose => S::HelpConfirmClose,
            Field::ConfirmPaste => S::HelpConfirmPaste,
            Field::AgentQuotas => S::HelpAgentQuotas,
            Field::AgentTools => S::HelpAgentTools,
            Field::IsolatedBrowser => S::HelpIsolatedBrowser,
            Field::UpdateAgents => S::HelpUpdateAgents,
            Field::CheckUpdates => S::HelpCheckUpdates,
            Field::RestoreSession => S::HelpRestoreSession,
            Field::StreamMode => S::HelpStreamMode,
            Field::StreamKeys => S::HelpStreamKeys,
            Field::StreamFontSize => S::HelpStreamFontSize,
            Field::OpenFile => S::HelpOpenFile,
        })
    }
}

// ───────────────────────── Values ─────────────────────────

/// Index of a field in `ENTRIES`.
fn first_field(f: Field) -> usize {
    ENTRIES.iter().position(|e| matches!(e, Entry::Field(x) if *x == f)).unwrap_or(1)
}

/// (min, max, step)
fn number_spec(f: Field) -> (f32, f32, f32) {
    match f {
        Field::FontSize | Field::StreamFontSize => (6.0, 72.0, 1.0),
        Field::LineHeight => (0.8, 2.0, 0.05),
        Field::Padding => (config::MIN_PADDING, 40.0, 1.0),
        Field::QuakeHeight => (0.2, 0.95, 0.05),
        _ => (0.3, 1.0, 0.05),
    }
}

fn number_get(cfg: &Config, f: Field) -> f32 {
    match f {
        Field::FontSize => cfg.font_size,
        Field::StreamFontSize => cfg.stream_font_size,
        Field::LineHeight => cfg.line_height,
        Field::Padding => cfg.padding,
        Field::QuakeHeight => cfg.quake_height,
        _ => cfg.background_opacity,
    }
}

fn number_set(cfg: &mut Config, f: Field, v: f32) {
    match f {
        Field::FontSize => cfg.font_size = v,
        Field::StreamFontSize => cfg.stream_font_size = v,
        Field::LineHeight => cfg.line_height = v,
        Field::Padding => cfg.padding = v,
        Field::QuakeHeight => cfg.quake_height = v,
        _ => cfg.background_opacity = v,
    }
}

fn toggle(cfg: &mut Config, f: Field) -> &mut bool {
    match f {
        Field::StartScreen => &mut cfg.start_screen,
        Field::Ligatures => &mut cfg.ligatures,
        Field::QuakeMode => &mut cfg.quake_mode,
        Field::CursorBlink => &mut cfg.cursor_blink,
        Field::Animations => &mut cfg.animations,
        Field::Blur => &mut cfg.background_blur,
        Field::CopyOnSelect => &mut cfg.copy_on_select,
        Field::HistoryMenu => &mut cfg.history_menu,
        Field::Autosuggest => &mut cfg.autosuggest,
        Field::FilePreview => &mut cfg.file_preview,
        Field::AgentNotify => &mut cfg.agent_notifications,
        Field::NotificationSound => &mut cfg.notification_sound,
        Field::ConfirmPaste => &mut cfg.confirm_multiline_paste,
        Field::AgentQuotas => &mut cfg.agent_quotas,
        Field::AgentTools => &mut cfg.agent_tools,
        Field::IsolatedBrowser => &mut cfg.isolated_browser,
        Field::UpdateAgents => &mut cfg.update_agents,
        Field::CheckUpdates => &mut cfg.check_updates,
        Field::RestoreSession => &mut cfg.restore_session,
        Field::StreamMode => &mut cfg.stream_mode,
        Field::StreamKeys => &mut cfg.stream_keys,
        _ => &mut cfg.dim_inactive_panes,
    }
}

fn toggle_get(cfg: &Config, f: Field) -> bool {
    match f {
        Field::StartScreen => cfg.start_screen,
        Field::Ligatures => cfg.ligatures,
        Field::QuakeMode => cfg.quake_mode,
        Field::CursorBlink => cfg.cursor_blink,
        Field::Animations => cfg.animations,
        Field::Blur => cfg.background_blur,
        Field::CopyOnSelect => cfg.copy_on_select,
        Field::HistoryMenu => cfg.history_menu,
        Field::Autosuggest => cfg.autosuggest,
        Field::FilePreview => cfg.file_preview,
        Field::AgentNotify => cfg.agent_notifications,
        Field::NotificationSound => cfg.notification_sound,
        Field::ConfirmPaste => cfg.confirm_multiline_paste,
        Field::AgentQuotas => cfg.agent_quotas,
        Field::AgentTools => cfg.agent_tools,
        Field::IsolatedBrowser => cfg.isolated_browser,
        Field::UpdateAgents => cfg.update_agents,
        Field::CheckUpdates => cfg.check_updates,
        Field::RestoreSession => cfg.restore_session,
        Field::StreamMode => cfg.stream_mode,
        Field::StreamKeys => cfg.stream_keys,
        _ => cfg.dim_inactive_panes,
    }
}

fn nearest(values: impl Iterator<Item = f32>, v: f32) -> usize {
    values
        .enumerate()
        .map(|(i, x)| (i, if x.is_infinite() && v.is_infinite() { 0.0 } else { (x - v).abs() }))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn step(i: usize, delta: i32, n: usize, wrap: bool) -> usize {
    let j = i as i64 + delta as i64;
    if wrap {
        j.rem_euclid(n as i64) as usize
    } else {
        j.clamp(0, n as i64 - 1) as usize
    }
}

fn fmt_num(v: f32) -> String {
    if (v - v.round()).abs() < 0.001 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

fn fmt_lines(n: usize) -> String {
    // Thousands separator starting at five digits (10 000 / 10,000), per Spanish style rules.
    let digits = n.to_string();
    if digits.len() < 5 {
        return tf(S::LinesN, &[&digits]);
    }
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(t(S::ThousandsSep));
        }
        out.push(c);
    }
    tf(S::LinesN, &[&out])
}

/// Index of `cursor_color` in `CURSOR_COLORS` ("#09f" matches "#0099ff").
/// `None` for a custom color.
fn cursor_color_index(cfg: &Config) -> Option<usize> {
    let v = cfg.cursor_color.trim();
    if v.eq_ignore_ascii_case("theme") {
        return Some(0);
    }
    let Some(c) = Color::hex(v) else { return Some(0) };
    CURSOR_COLORS.iter().position(|(id, _)| Color::hex(id).is_some_and(|p| p.to_rgb() == c.to_rgb()))
}

fn current_font(cfg: &Config) -> &str {
    cfg.font_family.as_deref().unwrap_or("Hack")
}

fn value_label(cfg: &Config, f: Field) -> String {
    match f {
        Field::Language => Lang::from_id(&cfg.language).native_name().to_string(),
        Field::Theme => themes::label(&cfg.theme),
        Field::Font => current_font(cfg).to_string(),
        Field::FontSize => format!("{} pt", fmt_num(cfg.font_size)),
        Field::StreamFontSize => format!("{} pt", fmt_num(cfg.stream_font_size)),
        Field::LineHeight => format!("{:.2}", cfg.line_height),
        Field::Padding => format!("{} pt", fmt_num(cfg.padding)),
        Field::Opacity => format!("{} %", (cfg.background_opacity * 100.0).round()),
        Field::QuakeHeight => format!("{} %", (cfg.quake_height * 100.0).round()),
        Field::Prompt => PROMPTS
            .iter()
            .find(|(id, _)| *id == cfg.prompt)
            .map(|(_, l)| t(*l).to_string())
            .unwrap_or_else(|| t(S::PromptMidterm).into()),
        Field::Shell => match cfg.shell.as_deref().filter(|s| !s.is_empty()) {
            None => t(S::ShellDefault).into(),
            Some(s) => SHELLS
                .iter()
                .find(|(id, _)| *id == s)
                .map(|(_, label)| (*label).to_string())
                .unwrap_or_else(|| s.rsplit(['/', '\\']).next().unwrap_or(s).to_string()),
        },
        Field::Bell => BELLS
            .iter()
            .find(|(id, _)| *id == cfg.bell)
            .map(|(_, l)| t(*l).to_string())
            .unwrap_or_else(|| t(S::BellNone).into()),
        Field::ConfirmClose => CONFIRM_CLOSE
            .iter()
            .find(|(id, _)| *id == cfg.confirm_close)
            .map(|(_, l)| t(*l).to_string())
            .unwrap_or_else(|| t(S::ConfirmNever).into()),
        Field::Cursor => CURSORS
            .iter()
            .find(|(id, _)| matches!((cfg.cursor_style.as_str(), *id), (a, b) if a == b || (a == "bar" && b == "beam")))
            .map(|(_, l)| t(*l).to_string())
            .unwrap_or_else(|| t(S::CursorBlock).into()),
        Field::CursorColor => match cursor_color_index(cfg) {
            Some(i) => t(CURSOR_COLORS[i].1).into(),
            None => cfg.cursor_color.trim().to_ascii_lowercase(),
        },
        Field::OptionAsAlt => OPTION_ALT
            .iter()
            .find(|(id, _)| *id == cfg.option_as_alt)
            .map(|(_, l)| t(*l).to_string())
            .unwrap_or_else(|| t(S::AltNone).into()),
        Field::ClipboardRead => CLIPBOARD_READ
            .iter()
            .find(|(id, _)| *id == cfg.clipboard_read)
            .map(|(_, l)| t(*l).to_string())
            .unwrap_or_else(|| t(S::ClipboardReadAsk).into()),
        Field::Scrollback => fmt_lines(cfg.scrollback),
        Field::Notify if cfg.notify_after_secs.is_infinite() => t(S::NotifyNever).into(),
        Field::Notify => tf(S::NotifyAfter, &[&fmt_num(cfg.notify_after_secs)]),
        Field::StartScreen
        | Field::Ligatures
        | Field::QuakeMode
        | Field::CursorBlink
        | Field::Animations
        | Field::Blur
        | Field::CopyOnSelect
        | Field::DimInactive
        | Field::HistoryMenu
        | Field::Autosuggest
        | Field::FilePreview
        | Field::AgentNotify
        | Field::NotificationSound
        | Field::ConfirmPaste
        | Field::AgentQuotas
        | Field::AgentTools
        | Field::IsolatedBrowser
        | Field::UpdateAgents
        | Field::CheckUpdates
        | Field::RestoreSession
        | Field::StreamMode
        | Field::StreamKeys
        | Field::OpenFile => String::new(),
    }
}

/// Options for a list field: (value, display label).
fn list_options(f: Field, fonts: &[String]) -> Vec<(String, String)> {
    match f {
        Field::Theme => themes::all_entries(),
        _ => {
            fonts.iter().map(|n| (n.clone(), if n == "Hack" { tf(S::FontBundled, &[n]) } else { n.clone() })).collect()
        },
    }
}

fn list_is_current(cfg: &Config, f: Field, value: &str) -> bool {
    match f {
        Field::Theme => themes::label(value) == themes::label(&cfg.theme),
        _ => value.eq_ignore_ascii_case(current_font(cfg)),
    }
}

fn list_set(cfg: &mut Config, f: Field, value: &str) {
    match f {
        Field::Theme => cfg.theme = value.to_string(),
        _ => cfg.font_family = Some(value.to_string()),
    }
}

/// Steps a field by `delta`. `wrap`: wraps around from last to first.
fn adjust(cfg: &mut Config, f: Field, delta: i32, fonts: &[String], wrap: bool) {
    match f.kind() {
        Kind::Number => {
            let (lo, hi, st) = number_spec(f);
            let v = ((number_get(cfg, f) + st * delta as f32) * 100.0).round() / 100.0;
            number_set(cfg, f, v.clamp(lo, hi));
        },
        Kind::Toggle => {
            let t = toggle(cfg, f);
            *t = !*t;
        },
        Kind::Choice => match f {
            Field::Language => {
                let i = Lang::ALL.iter().position(|(l, _, _)| *l == Lang::from_id(&cfg.language)).unwrap_or(0);
                cfg.language = Lang::ALL[step(i, delta, Lang::ALL.len(), true)].1.into();
            },
            Field::Prompt => {
                let i = PROMPTS.iter().position(|(id, _)| *id == cfg.prompt).unwrap_or(0);
                cfg.prompt = PROMPTS[step(i, delta, PROMPTS.len(), true)].0.into();
            },
            Field::Shell => {
                let cur = cfg.shell.as_deref().unwrap_or("");
                let avail: Vec<&str> = SHELLS
                    .iter()
                    .map(|(id, _)| *id)
                    .filter(|id| id.is_empty() || cfg!(windows) || std::path::Path::new(id).exists())
                    .collect();
                let i = avail.iter().position(|id| *id == cur).unwrap_or(0);
                let next = avail[step(i, delta, avail.len(), true)];
                cfg.shell = (!next.is_empty()).then(|| next.to_string());
            },
            Field::Bell => {
                let i = BELLS.iter().position(|(id, _)| *id == cfg.bell).unwrap_or(0);
                cfg.bell = BELLS[step(i, delta, BELLS.len(), true)].0.into();
            },
            Field::ConfirmClose => {
                let i = CONFIRM_CLOSE.iter().position(|(id, _)| *id == cfg.confirm_close).unwrap_or(0);
                cfg.confirm_close = CONFIRM_CLOSE[step(i, delta, CONFIRM_CLOSE.len(), true)].0.into();
            },
            Field::Cursor => {
                let i = CURSORS.iter().position(|(id, _)| *id == cfg.cursor_style).unwrap_or(0);
                cfg.cursor_style = CURSORS[step(i, delta, CURSORS.len(), true)].0.into();
            },
            Field::CursorColor => {
                let i = cursor_color_index(cfg).unwrap_or(0);
                cfg.cursor_color = CURSOR_COLORS[step(i, delta, CURSOR_COLORS.len(), true)].0.into();
            },
            Field::OptionAsAlt => {
                let i = OPTION_ALT.iter().position(|(id, _)| *id == cfg.option_as_alt).unwrap_or(0);
                cfg.option_as_alt = OPTION_ALT[step(i, delta, OPTION_ALT.len(), true)].0.into();
            },
            Field::ClipboardRead => {
                let i = CLIPBOARD_READ.iter().position(|(id, _)| *id == cfg.clipboard_read).unwrap_or(0);
                cfg.clipboard_read = CLIPBOARD_READ[step(i, delta, CLIPBOARD_READ.len(), true)].0.into();
            },
            Field::Scrollback => {
                let i = nearest(SCROLLBACK.iter().map(|&n| n as f32), cfg.scrollback as f32);
                cfg.scrollback = SCROLLBACK[step(i, delta, SCROLLBACK.len(), wrap)];
            },
            _ => {
                let i = nearest(NOTIFY.iter().copied(), cfg.notify_after_secs);
                cfg.notify_after_secs = NOTIFY[step(i, delta, NOTIFY.len(), wrap)];
            },
        },
        Kind::List => {
            let opts = list_options(f, fonts);
            if opts.is_empty() {
                return;
            }
            let i = opts.iter().position(|(v, _)| list_is_current(cfg, f, v));
            let j = match i {
                Some(i) => step(i, delta, opts.len(), true),
                None => 0,
            };
            list_set(cfg, f, &opts[j].0);
        },
        Kind::Button => {},
    }
}

// ───────────────────────── Saving ─────────────────────────

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn toml_float(v: f32) -> String {
    if v.is_infinite() {
        return if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0');
    if s.ends_with('.') {
        format!("{s}0")
    } else {
        s.to_string()
    }
}

/// config.toml keys that changed from `old` to `new` (only those managed by this panel).
pub fn changed_keys(old: &Config, new: &Config) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if old.language != new.language {
        out.push(("language", toml_str(&new.language)));
    }
    if old.theme != new.theme {
        out.push(("theme", toml_str(&new.theme)));
    }
    if old.font_family != new.font_family {
        if let Some(f) = &new.font_family {
            out.push(("font_family", toml_str(f)));
        }
    }
    for (key, a, b) in [
        ("font_size", old.font_size, new.font_size),
        ("line_height", old.line_height, new.line_height),
        ("padding", old.padding, new.padding),
        ("background_opacity", old.background_opacity, new.background_opacity),
        ("quake_height", old.quake_height, new.quake_height),
        ("notify_after_secs", old.notify_after_secs, new.notify_after_secs),
        ("stream_font_size", old.stream_font_size, new.stream_font_size),
    ] {
        if a != b {
            out.push((key, toml_float(b)));
        }
    }
    if old.prompt != new.prompt {
        out.push(("prompt", toml_str(&new.prompt)));
    }
    if old.shell != new.shell {
        out.push(("shell", toml_str(new.shell.as_deref().unwrap_or(""))));
    }
    if old.bell != new.bell {
        out.push(("bell", toml_str(&new.bell)));
    }
    if old.confirm_close != new.confirm_close {
        out.push(("confirm_close", toml_str(&new.confirm_close)));
    }
    if old.cursor_style != new.cursor_style {
        out.push(("cursor_style", toml_str(&new.cursor_style)));
    }
    if old.cursor_color != new.cursor_color {
        out.push(("cursor_color", toml_str(&new.cursor_color)));
    }
    if old.option_as_alt != new.option_as_alt {
        out.push(("option_as_alt", toml_str(&new.option_as_alt)));
    }
    if old.clipboard_read != new.clipboard_read {
        out.push(("clipboard_read", toml_str(&new.clipboard_read)));
    }
    if old.scrollback != new.scrollback {
        out.push(("scrollback", new.scrollback.to_string()));
    }
    for (key, a, b) in [
        ("start_screen", old.start_screen, new.start_screen),
        ("ligatures", old.ligatures, new.ligatures),
        ("quake_mode", old.quake_mode, new.quake_mode),
        ("cursor_blink", old.cursor_blink, new.cursor_blink),
        ("animations", old.animations, new.animations),
        ("background_blur", old.background_blur, new.background_blur),
        ("copy_on_select", old.copy_on_select, new.copy_on_select),
        ("history_menu", old.history_menu, new.history_menu),
        ("autosuggest", old.autosuggest, new.autosuggest),
        ("file_preview", old.file_preview, new.file_preview),
        ("agent_notifications", old.agent_notifications, new.agent_notifications),
        ("notification_sound", old.notification_sound, new.notification_sound),
        ("confirm_multiline_paste", old.confirm_multiline_paste, new.confirm_multiline_paste),
        ("agent_quotas", old.agent_quotas, new.agent_quotas),
        ("agent_tools", old.agent_tools, new.agent_tools),
        ("isolated_browser", old.isolated_browser, new.isolated_browser),
        ("update_agents", old.update_agents, new.update_agents),
        ("check_updates", old.check_updates, new.check_updates),
        ("restore_session", old.restore_session, new.restore_session),
        ("stream_mode", old.stream_mode, new.stream_mode),
        ("stream_keys", old.stream_keys, new.stream_keys),
        ("dim_inactive_panes", old.dim_inactive_panes, new.dim_inactive_panes),
    ] {
        if a != b {
            out.push((key, b.to_string()));
        }
    }
    out
}

/// Key name if the line is an uncommented `key = value`.
fn key_of(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let (key, rest) = if let Some(quote @ ('"' | '\'')) = t.chars().next() {
        let q = &t[1..];
        let end = q.find(quote)?;
        (&q[..end], &q[end + 1..])
    } else {
        let end = t.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(t.len());
        (&t[..end], &t[end..])
    };
    (!key.is_empty() && rest.trim_start().starts_with('=')).then_some(key)
}

/// Like `key_of`, but for a commented example (`# key = value`).
fn commented_key_of(line: &str) -> Option<&str> {
    let t = line.trim_start().strip_prefix('#')?;
    key_of(t.trim_start_matches('#'))
}

/// Replaces the value in a `key = value  # comment` line without shifting the comment.
fn replace_value(line: &str, value: &str) -> String {
    let Some(eq) = line.find('=') else { return line.to_string() };
    let rest = &line[eq + 1..];
    let start = rest.len() - rest.trim_start().len();
    let v = &rest[start..];
    let end = match v.chars().next() {
        Some(q @ ('"' | '\'')) => {
            let mut esc = false;
            v.char_indices()
                .skip(1)
                .find(|&(_, c)| {
                    let close = c == q && !esc;
                    esc = q == '"' && c == '\\' && !esc;
                    close
                })
                .map(|(i, _)| i + 1)
                .unwrap_or(v.len())
        },
        _ => v.find('#').unwrap_or(v.len()),
    };
    let head = format!("{} {value}", line[..=eq].trim_end());
    let tail = &v[end..];
    match tail.find('#') {
        Some(h) => {
            // Keep the comment aligned at its original column if it fits.
            let old_col = line.len() - tail.len() + h;
            let pad = old_col.saturating_sub(head.len()).max(1);
            format!("{head}{}{}", " ".repeat(pad), &tail[h..])
        },
        None => head,
    }
}

/// Sets `key = value` at the TOML root: edits the existing line, uncomments the example
/// (`# key = …`), or inserts it after the last root key.
pub fn set_root_key(text: &str, key: &str, value: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // A line inside a multiline string can look like a setting.
    // In that case, use the parser's real value span, even across multiple lines.
    if text.contains("\"\"\"") || text.contains("'''") {
        type Root = std::collections::BTreeMap<String, toml::Spanned<serde::de::IgnoredAny>>;
        if let Ok(root) = toml::from_str::<Root>(text) {
            if let Some(current) = root.get(key) {
                let mut out = text.to_owned();
                out.replace_range(current.span(), value);
                return out;
            }
            return format!("{key} = {value}{nl}{text}");
        }
    }
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let root_end = lines.iter().position(|l| l.trim_start().starts_with('[')).unwrap_or(lines.len());
    if let Some(i) = (0..root_end).find(|&i| key_of(&lines[i]) == Some(key)) {
        lines[i] = replace_value(&lines[i], value);
    } else if let Some(i) = (0..root_end).find(|&i| commented_key_of(&lines[i]) == Some(key)) {
        let indent = &lines[i][..lines[i].len() - lines[i].trim_start().len()];
        let bare = lines[i].trim_start().trim_start_matches('#').trim_start();
        lines[i] = format!("{indent}{}", replace_value(bare, value));
    } else {
        let at = (0..root_end).rev().find(|&i| key_of(&lines[i]).is_some()).map(|i| i + 1).unwrap_or(0);
        lines.insert(at, format!("{key} = {value}"));
    }
    let mut out = lines.join(nl);
    out.push_str(nl);
    out
}

/// Writes changes to config.toml (creating it with defaults if it does not exist).
pub fn save(changes: &[(&str, String)]) -> Result<(), String> {
    save_to(&config::config_path(), changes)
}

fn save_to(path: &std::path::Path, changes: &[(&str, String)]) -> Result<(), String> {
    if changes.is_empty() {
        return Ok(());
    }
    // Only fall back to defaults if missing: if unreadable (invalid UTF-8, permissions),
    // overwriting it would wipe the user's configuration.
    let previous = match config::read_text(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(tf(S::SaveWriteFailed, &[&e])),
    };
    let mut new = previous.clone().unwrap_or_else(config::default_text);
    // `IgnoredAny`: validates syntax like parsing into `toml::Table`, without building the tree
    // (and without pulling its construction code into the binary).
    if toml::from_str::<serde::de::IgnoredAny>(&new).is_err() {
        return Err(t(S::SaveConfigBroken).into());
    }
    for (k, v) in changes {
        new = set_root_key(&new, k, v);
    }
    toml::from_str::<Config>(&new).map_err(|e| tf(S::SaveFailed, &[&e.message()]))?;
    config::replace_text(path, previous.as_deref(), &new).map_err(|e| tf(S::SaveWriteFailed, &[&e]))
}

// ───────────────────────── State and interaction ─────────────────────────

pub enum Key {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Tab,
    BackTab,
    Enter,
    Escape,
    Backspace,
    Text(String),
}

// Lives only for the duration of handling a key or click: not worth boxing.
#[allow(clippy::large_enum_variant)]
pub enum Intent {
    Nothing,
    Redraw,
    Close,
    OpenFile,
    /// Applies this configuration. With `save_from`, saves the diff relative to it.
    Apply {
        cfg: Config,
        save_from: Option<Config>,
    },
}

pub struct Picker {
    field: Field,
    query: String,
    options: Vec<(String, String)>,
    results: Vec<usize>,
    selected: usize,
    scroll: usize,
    follow: bool,
    /// Configuration when the picker opened: Esc reverts to it.
    original: Config,
}

impl Picker {
    fn refilter(&mut self) {
        let keep = self.results.get(self.selected).copied();
        let q = self.query.trim();
        if q.is_empty() {
            self.results = (0..self.options.len()).collect();
        } else {
            let q = Fuzzy::new(q);
            let mut scored: Vec<(i32, usize)> =
                self.options.iter().enumerate().filter_map(|(i, (_, l))| Some((q.score(l)?, i))).collect();
            crate::sort::by(&mut scored, |a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            self.results = scored.into_iter().map(|(_, i)| i).collect();
        }
        self.selected = keep.and_then(|k| self.results.iter().position(|&r| r == k)).unwrap_or(0);
        self.follow = true;
    }

    fn value(&self) -> Option<&str> {
        self.results.get(self.selected).map(|&i| self.options[i].0.as_str())
    }

    /// Original configuration with the selected option applied.
    fn with_selected(&self) -> Option<Config> {
        let mut cfg = self.original.clone();
        list_set(&mut cfg, self.field, self.value()?);
        Some(cfg)
    }
}

pub struct Prefs {
    /// Index into `ENTRIES` (always a field).
    selected: usize,
    scroll: usize,
    follow: bool,
    picker: Option<Picker>,
    fonts: Option<Vec<String>>,
    last: Option<PrefsLayout>,
    /// When it was opened (animates in via `anim::opening`).
    pub opened: std::time::Instant,
}

impl Prefs {
    pub fn new() -> Prefs {
        let opened = std::time::Instant::now();
        Prefs {
            selected: first_field(Field::Theme),
            scroll: 0,
            follow: true,
            picker: None,
            fonts: None,
            last: None,
            opened,
        }
    }

    pub fn picking(&self) -> bool {
        self.picker.is_some()
    }

    fn field(&self) -> Field {
        match ENTRIES[self.selected] {
            Entry::Field(f) => f,
            Entry::Section(_) => Field::Theme,
        }
    }

    fn fonts(&mut self, cfg: &Config) -> Vec<String> {
        let list = self.fonts.get_or_insert_with(font::monospace_families);
        let current = current_font(cfg);
        for f in ["Hack", current] {
            if !list.iter().any(|x| x.eq_ignore_ascii_case(f)) {
                list.push(f.to_string());
                crate::sort::by_cached_key(list, |x| x.to_lowercase());
            }
        }
        list.clone()
    }

    fn move_sel(&mut self, delta: i32) {
        let fields: Vec<usize> = (0..ENTRIES.len()).filter(|&i| matches!(ENTRIES[i], Entry::Field(_))).collect();
        let cur = fields.iter().position(|&i| i == self.selected).unwrap_or(0);
        self.selected = fields[step(cur, delta, fields.len(), false)];
        self.follow = true;
    }

    fn change(&mut self, cfg: &Config, delta: i32, wrap: bool) -> Intent {
        let f = self.field();
        if f.kind() == Kind::Button {
            return Intent::Nothing;
        }
        let fonts = if f == Field::Font { self.fonts(cfg) } else { Vec::new() };
        let mut new = cfg.clone();
        adjust(&mut new, f, delta, &fonts, wrap);
        Intent::Apply { cfg: new, save_from: Some(cfg.clone()) }
    }

    fn activate(&mut self, cfg: &Config) -> Intent {
        let f = self.field();
        match f.kind() {
            Kind::Toggle | Kind::Choice => self.change(cfg, 1, true),
            Kind::List => {
                let fonts = if f == Field::Font { self.fonts(cfg) } else { Vec::new() };
                let options = list_options(f, &fonts);
                let selected = options.iter().position(|(v, _)| list_is_current(cfg, f, v)).unwrap_or(0);
                self.picker = Some(Picker {
                    field: f,
                    query: String::new(),
                    results: (0..options.len()).collect(),
                    options,
                    selected,
                    scroll: 0,
                    follow: true,
                    original: cfg.clone(),
                });
                Intent::Redraw
            },
            Kind::Button => Intent::OpenFile,
            Kind::Number => Intent::Redraw,
        }
    }

    /// Closes the picker and reverts to the configuration before it opened.
    fn cancel_picker(&mut self) -> Intent {
        match self.picker.take() {
            Some(p) => Intent::Apply { cfg: p.original, save_from: None },
            None => Intent::Close,
        }
    }

    fn confirm_picker(&mut self) -> Intent {
        let Some(p) = self.picker.take() else { return Intent::Nothing };
        match p.with_selected() {
            Some(cfg) => Intent::Apply { cfg, save_from: Some(p.original) },
            None => Intent::Apply { cfg: p.original, save_from: None },
        }
    }

    pub fn key(&mut self, k: Key, cfg: &Config) -> Intent {
        if let Some(p) = self.picker.as_mut() {
            let moved = match k {
                Key::Escape => return self.cancel_picker(),
                Key::Enter => return self.confirm_picker(),
                Key::Up | Key::BackTab => -1,
                Key::Down | Key::Tab => 1,
                Key::PageUp => -10,
                Key::PageDown => 10,
                Key::Home => -(p.results.len() as i32),
                Key::End => p.results.len() as i32,
                Key::Backspace => {
                    p.query.pop();
                    p.refilter();
                    return Intent::Redraw;
                },
                Key::Text(t) => {
                    p.query.push_str(&t);
                    p.refilter();
                    return Intent::Redraw;
                },
                Key::Left | Key::Right => return Intent::Nothing,
            };
            if p.results.is_empty() {
                return Intent::Nothing;
            }
            p.selected = step(p.selected, moved, p.results.len(), false);
            p.follow = true;
            // Live preview: apply without saving.
            return match p.with_selected() {
                Some(cfg) => Intent::Apply { cfg, save_from: None },
                None => Intent::Redraw,
            };
        }
        match k {
            Key::Up | Key::BackTab => self.move_sel(-1),
            Key::Down | Key::Tab => self.move_sel(1),
            Key::PageUp | Key::Home => self.move_sel(-(ENTRIES.len() as i32)),
            Key::PageDown | Key::End => self.move_sel(ENTRIES.len() as i32),
            Key::Left => return self.change(cfg, -1, false),
            Key::Right => return self.change(cfg, 1, false),
            Key::Enter => return self.activate(cfg),
            Key::Text(t) if t == " " => return self.activate(cfg),
            Key::Escape => return Intent::Close,
            _ => return Intent::Nothing,
        }
        Intent::Redraw
    }

    pub fn click(&mut self, x: f32, y: f32, cfg: &Config) -> Intent {
        let Some(lay) = &self.last else { return Intent::Nothing };
        if !lay.rect.contains(x, y) {
            return self.cancel_picker();
        }
        if self.picker.is_some() {
            let hit = lay.picker_rows.iter().find(|(_, r)| r.contains(x, y)).map(|(i, _)| *i);
            if let (Some(i), Some(p)) = (hit, self.picker.as_mut()) {
                p.selected = i;
                return self.confirm_picker();
            }
            return Intent::Nothing;
        }
        let Some(row) = lay.rows.iter().find(|r| r.rect.contains(x, y)) else { return Intent::Nothing };
        let (entry, minus, plus) = (row.entry, row.minus, row.plus);
        self.selected = entry;
        if minus.contains(x, y) {
            self.change(cfg, -1, false)
        } else if plus.contains(x, y) {
            self.change(cfg, 1, false)
        } else {
            self.activate(cfg)
        }
    }

    /// Mouse wheel: scrolls the list without moving the selection.
    pub fn wheel(&mut self, lines: i32) {
        let cap = self.last.as_ref().map(|l| l.cap).unwrap_or(1);
        let (scroll, total) = match self.picker.as_mut() {
            Some(p) => {
                p.follow = false;
                (&mut p.scroll, p.results.len())
            },
            None => {
                self.follow = false;
                (&mut self.scroll, ENTRIES.len())
            },
        };
        let max = total.saturating_sub(cap) as i64;
        *scroll = (*scroll as i64 - lines as i64).clamp(0, max) as usize;
    }

    /// Composed or pasted text: filters the open picker list, if any.
    pub fn type_text(&mut self, text: &str) {
        if let Some(p) = self.picker.as_mut() {
            p.query.push_str(text);
            p.refilter();
        }
    }
}

// ───────────────────────── Drawing ─────────────────────────

struct RowHit {
    entry: usize,
    rect: Rect,
    minus: Rect,
    plus: Rect,
}

pub struct PrefsLayout {
    rect: Rect,
    cap: usize,
    rows: Vec<RowHit>,
    picker_rows: Vec<(usize, Rect)>,
}

fn keep_visible(scroll: &mut usize, sel: usize, cap: usize) {
    if sel < *scroll {
        *scroll = sel;
    } else if sel >= *scroll + cap {
        *scroll = sel + 1 - cap;
    }
}

fn config_path_label() -> String {
    let path = config::config_path();
    let home = config::home_dir();
    match path.strip_prefix(&home) {
        Ok(rest) if home != std::path::Path::new("/") => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

pub fn draw(ctx: &mut Ctx, p: &mut Prefs, cfg: &Config, win: (f32, f32), top: f32) {
    let theme = ctx.theme;
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let line = s.round().max(1.0);
    let w = (cw * 72.0).min(win.0 - 32.0 * s).max((cw * 36.0).min(win.0)).round();
    let x = ((win.0 - w) / 2.0).round();
    let head_h = (ch * 2.4).round();
    let row_h = (ch * 1.6).round();
    let foot_h = (ch * 2.4).round();
    let inner = (6.0 * s).round();
    let avail = win.1 - top - 24.0 * s - head_h - foot_h - 2.0 * inner;
    let cap = ((avail / row_h).floor().max(3.0)) as usize;

    // Scroll: follow the selection after keyboard navigation.
    let total = match p.picker.as_mut() {
        Some(pk) => {
            if pk.follow {
                keep_visible(&mut pk.scroll, pk.selected, cap);
                pk.follow = false;
            }
            pk.scroll = pk.scroll.min(pk.results.len().saturating_sub(cap));
            pk.options.len().max(1)
        },
        None => {
            if p.follow {
                // If the field is the first in its section, keep its section header visible.
                let sel = if p.selected > 0 && matches!(ENTRIES[p.selected - 1], Entry::Section(_)) {
                    p.selected - 1
                } else {
                    p.selected
                };
                keep_visible(&mut p.scroll, sel, cap);
                if p.selected >= p.scroll + cap {
                    p.scroll = p.selected + 1 - cap;
                }
                p.follow = false;
            }
            p.scroll = p.scroll.min(ENTRIES.len().saturating_sub(cap));
            ENTRIES.len()
        },
    };
    let n = total.min(cap);
    let h = head_h + 2.0 * inner + n as f32 * row_h + foot_h;
    let rect = Rect::new(x, top.round(), w, h.round());

    ctx.frame.rect(L_TOP, 0.0, 0.0, win.0, win.1, Color([0.0, 0.0, 0.0, if theme.dark { 0.35 } else { 0.12 }]));
    let panel = if theme.dark { theme.bg.mix(theme.fg, 0.04) } else { theme.bg };
    ctx.rect(L_TOP, rect, panel);
    ctx.border(L_TOP, rect, line, theme.border);
    ctx.frame.rect(L_TOP, rect.x, rect.y + head_h, rect.w, line, theme.border);
    ctx.frame.rect(L_TOP, rect.x, rect.y + rect.h - foot_h, rect.w, line, theme.border);

    // Render labels with the system UI font, like macOS Settings.
    const UI: u8 = font::UI;
    const UI_BOLD: u8 = font::UI | font::BOLD;
    let ui = ctx.fonts.cell(UI);
    let body = Rect::new(rect.x, rect.y + head_h + inner, rect.w, n as f32 * row_h);
    let head_ty = rect.y + ((head_h - ui.h) / 2.0).round();
    let foot_ty = rect.y + rect.h - foot_h + ((foot_h - ui.h) / 2.0).round();
    let row_ty = |row: Rect| row.y + ((row_h - ui.h) / 2.0).round();

    let mut rows = Vec::new();
    let mut picker_rows = Vec::new();
    if let Some(pk) = &p.picker {
        // Header: field name and search filter.
        let x0 = ctx.text(L_TOP, rect.x + 2.0 * cw, head_ty, pk.field.label(), theme.fg, UI_BOLD);
        let x1 = ctx.text(L_TOP, x0 + cw, head_ty, "› ", theme.accent, UI);
        let count = tf(S::PickerCount, &[&pk.results.len(), &pk.options.len()]);
        let count_w = ctx.text_width_in(&count, UI);
        let room = (rect.x + rect.w - x1 - count_w - 4.0 * cw).max(cw);
        let (shown, color) = if pk.query.is_empty() {
            (ctx.fit(t(S::PickerFilter), room, UI), theme.muted)
        } else {
            // If it overflows, show the tail where the user is typing.
            (ctx.fit_tail(&pk.query, room, UI), theme.fg)
        };
        let end = ctx.text(L_TOP, x1, head_ty, &shown, color, UI);
        let caret = if pk.query.is_empty() { x1 } else { end };
        ctx.frame.rect(L_TOP, caret.round() + 1.0, head_ty, (1.5 * s).round(), ui.h, theme.accent);
        ctx.text(L_TOP, (rect.x + rect.w - 2.0 * cw - count_w).round(), head_ty, &count, theme.muted, UI);

        if pk.results.is_empty() {
            let ty = row_ty(body);
            ctx.text(L_TOP, rect.x + 3.0 * cw, ty, t(S::PickerEmpty), theme.muted, UI);
        }
        for i in 0..n {
            let idx = pk.scroll + i;
            let Some(&opt) = pk.results.get(idx) else { break };
            let (value, label) = &pk.options[opt];
            let row = Rect::new(rect.x, body.y + i as f32 * row_h, rect.w, row_h);
            let ty = row_ty(row);
            let selected = idx == pk.selected;
            if selected {
                ctx.rect(L_TOP, Rect::new(row.x + 4.0 * s, row.y, row.w - 8.0 * s, row.h), theme.accent.alpha(0.16));
            }
            let current = list_is_current(&pk.original, pk.field, value);
            let tag = if current { t(S::PickerCurrent) } else { "" };
            let tag_w = ctx.text_width_in(tag, UI);
            let label = ctx.fit(label, (row.w - tag_w - 7.0 * cw).max(cw), UI);
            let lc = if selected { theme.fg } else { theme.fg.alpha(0.85) };
            ctx.text(L_TOP, row.x + 3.0 * cw, ty, &label, lc, UI);
            if current {
                ctx.text(L_TOP, (row.x + row.w - 2.0 * cw - tag_w).round(), ty, tag, theme.muted, UI);
            }
            picker_rows.push((idx, row));
        }
        let hint = ctx.fit(t(S::PickerHint), rect.w - 4.0 * cw, UI);
        ctx.text(L_TOP, rect.x + 2.0 * cw, foot_ty, &hint, theme.muted, UI);
    } else {
        let title_end = ctx.text(L_TOP, rect.x + 2.0 * cw, head_ty, t(S::PrefsTitle), theme.fg, UI_BOLD);
        let path = ctx.fit(&config_path_label(), (rect.x + rect.w - title_end - 5.0 * cw).max(cw), UI);
        let pw = ctx.text_width_in(&path, UI);
        ctx.text(L_TOP, (rect.x + rect.w - 2.0 * cw - pw).round(), head_ty, &path, theme.muted, UI);

        let xr = rect.x + rect.w - 2.0 * cw;
        for i in 0..n {
            let entry = p.scroll + i;
            let Some(e) = ENTRIES.get(entry) else { break };
            let row = Rect::new(rect.x, body.y + i as f32 * row_h, rect.w, row_h);
            let ty = row_ty(row);
            let f = match e {
                Entry::Section(name) => {
                    ctx.text(L_TOP, row.x + 2.0 * cw, ty, &t(*name).to_uppercase(), theme.muted, UI_BOLD);
                    continue;
                },
                Entry::Field(f) => *f,
            };
            let selected = entry == p.selected;
            if selected {
                ctx.rect(L_TOP, Rect::new(row.x + 4.0 * s, row.y, row.w - 8.0 * s, row.h), theme.accent.alpha(0.16));
            }
            let lc = if selected { theme.fg } else { theme.fg.alpha(0.85) };
            let label_end = ctx.text(L_TOP, row.x + 3.0 * cw, ty, f.label(), lc, UI);

            let mut hit = RowHit { entry, rect: row, minus: Rect::default(), plus: Rect::default() };
            match f.kind() {
                Kind::Toggle => {
                    let on = toggle_get(cfg, f);
                    // Currently inactive: blur on an opaque window, or key overlay outside stream mode.
                    let off_effect = (f == Field::Blur && cfg.background_opacity >= 1.0)
                        || (f == Field::StreamKeys && !cfg.stream_mode);
                    let (tw, th) = ((2.6 * cw).round(), (ch * 0.72).round());
                    let track = Rect::new(xr - tw, row.y + ((row_h - th) / 2.0).round(), tw, th);
                    let mut color = if on { theme.accent } else { theme.muted.alpha(0.4) };
                    if off_effect {
                        color = color.alpha(0.5);
                    }
                    ctx.rect(L_TOP, track, color);
                    let m = (2.0 * s).round();
                    let k = th - 2.0 * m;
                    let kx = if on { track.x + track.w - m - k } else { track.x + m };
                    ctx.rect(L_TOP, Rect::new(kx, track.y + m, k, k), Color::rgb(255, 255, 255));
                },
                Kind::Button => {
                    let under = if selected { panel.mix(theme.accent, 0.16) } else { panel };
                    let fg = if selected { theme.fg.mix(theme.muted, 0.3) } else { theme.muted };
                    ctx.keys(L_TOP, "⌥⌘,", xr, row.y + row_h / 2.0, under, fg);
                },
                Kind::Number | Kind::Choice | Kind::List => {
                    let arrows = if selected { theme.fg } else { theme.muted };
                    let vc = if selected { theme.fg } else { theme.fg.alpha(0.85) };
                    // Swatches of the active theme palette, or the visible cursor color.
                    let swatches: &[Color] = match f {
                        Field::Theme => &theme.ansi[1..=6],
                        Field::CursorColor => std::slice::from_ref(&theme.cursor),
                        _ => &[],
                    };
                    let sw = (ch * 0.5).round();
                    let gap = (3.0 * s).round();
                    let sw_total = if swatches.is_empty() { 0.0 } else { swatches.len() as f32 * (sw + gap) + cw };
                    let room = (xr - label_end - 6.0 * cw - sw_total).max(cw);
                    let value = ctx.fit(&value_label(cfg, f), room, UI);
                    let vw = ctx.text_width_in(&value, UI);
                    // Center arrows in their one-cell slot since the UI font is proportional.
                    let centered = |cell_x: f32, w: f32| (cell_x + (cw - w) / 2.0).round();
                    let plus_x = xr - cw;
                    let vx = (plus_x - cw - vw).round();
                    let minus_x = vx - 2.0 * cw;
                    let px = centered(plus_x, ctx.text_width_in("›", UI));
                    let mx = centered(minus_x, ctx.text_width_in("‹", UI));
                    ctx.text(L_TOP, px, ty, "›", arrows, UI);
                    ctx.text(L_TOP, vx, ty, &value, vc, UI);
                    ctx.text(L_TOP, mx, ty, "‹", arrows, UI);
                    hit.minus = Rect::new(minus_x - 0.75 * cw, row.y, 2.5 * cw, row_h);
                    hit.plus = Rect::new(plus_x - 0.75 * cw, row.y, 2.5 * cw, row_h);
                    if !swatches.is_empty() {
                        let mut sx = minus_x - cw - swatches.len() as f32 * (sw + gap);
                        let sy = row.y + ((row_h - sw) / 2.0).round();
                        for c in swatches {
                            ctx.rect(L_TOP, Rect::new(sx.round(), sy, sw, sw), *c);
                            sx += sw + gap;
                        }
                    }
                },
            }
            rows.push(hit);
        }

        let f = p.field();
        let keys = match f.kind() {
            Kind::Toggle => t(S::HintToggle),
            Kind::Number => t(S::HintAdjust),
            Kind::Choice => t(S::HintChoice),
            Kind::List => t(S::HintList),
            Kind::Button => t(S::HintOpen),
        };
        let kw = ctx.text_width_in(keys, UI);
        let help = ctx.fit(f.help(), (rect.w - kw - 6.0 * cw).max(cw), UI);
        ctx.text(L_TOP, rect.x + 2.0 * cw, foot_ty, &help, theme.muted, UI);
        ctx.text(L_TOP, (rect.x + rect.w - 2.0 * cw - kw).round(), foot_ty, keys, theme.muted.alpha(0.8), UI);
    }

    p.last = Some(PrefsLayout { rect, cap, rows, picker_rows });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_line_strings_and_windows_newlines_survive_a_toggle() {
        let notes = "notes = '''\r\nagent_tools = true\r\n[colors]\r\n'''\r\n";
        let src = format!("{notes}agent_quotas = true   # ok\r\n");
        assert_eq!(set_root_key(&src, "agent_tools", "false"), format!("agent_tools = false\r\n{src}"));
        assert_eq!(set_root_key(&src, "agent_quotas", "false"), format!("{notes}agent_quotas = false   # ok\r\n"));
        assert_eq!(set_root_key("agent_tools = true\r\n", "agent_tools", "false"), "agent_tools = false\r\n");
    }

    #[test]
    fn saving_one_permission_preserves_the_rest_and_refuses_concurrent_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings/config.toml");
        let off = [("agent_quotas", "false".to_string())];
        save_to(&path, &off).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!toml::from_str::<Config>(&text).unwrap().agent_quotas);
        assert_eq!(text, set_root_key(&config::default_text(), "agent_quotas", "false"));
        let edited = "'agent_quotas' = true\nupdate_agents = false\nagent_tools = false\n";
        std::fs::write(&path, edited).unwrap();
        assert!(config::replace_text(&path, Some(&text), "").is_err());
        assert!(config::replace_text(&path, None, "").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        save_to(&path, &off).unwrap();
        let cfg: Config = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(!cfg.agent_quotas && !cfg.agent_tools && !cfg.update_agents);
        std::fs::write(&path, "broken = [").unwrap();
        assert!(save_to(&path, &off).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "broken = [");
    }

    #[cfg(unix)]
    #[test]
    fn saving_preferences_keeps_dotfile_symlinks_and_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let target = tmp.path().join("dotfiles");
        std::fs::write(&target, "agent_tools = false\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink("dotfiles", &path).unwrap();
        save_to(&path, &[("agent_quotas", "false".into())]).unwrap();
        assert!(path.is_symlink());
        assert_eq!(target.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::read_to_string(target).unwrap(), "agent_tools = false\nagent_quotas = false\n");
    }

    #[test]
    fn edits_existing_line_keeping_comment() {
        let src = "font_size = 13.0        # puntos\ntheme = \"dark\"\n";
        let out = set_root_key(src, "font_size", "14.0");
        assert_eq!(out, "font_size = 14.0        # puntos\ntheme = \"dark\"\n");
        let out = set_root_key(src, "theme", "\"nord\"");
        assert!(out.contains("theme = \"nord\"\n"));
    }

    #[test]
    fn uncomments_example_and_inserts_missing() {
        let src = "# font_family = \"Hack\"   # por defecto\nfont_size = 13.0\n\n[colors]\naccent = \"#fff\"\n";
        let out = set_root_key(src, "font_family", "\"JetBrains Mono\"");
        assert!(out.starts_with("font_family = \"JetBrains Mono\" # por defecto\n"), "{out}");
        let out = set_root_key(&out, "background_blur", "true");
        assert!(out.contains("font_size = 13.0\nbackground_blur = true\n"), "{out}");
        let parsed: Config = toml::from_str(&out).unwrap();
        assert!(parsed.background_blur);
        assert_eq!(parsed.font_family.as_deref(), Some("JetBrains Mono"));
        assert_eq!(parsed.colors.accent.as_deref(), Some("#fff"));
    }

    #[test]
    fn string_values_with_hash_and_quotes() {
        let src = "theme = \"a # b\"  # nota\n";
        // Comment stays aligned at the same column (17).
        assert_eq!(set_root_key(src, "theme", "\"nord\""), "theme = \"nord\"   # nota\n");
        let similar = "background = 1\nbackground_opacity = 1.0\n";
        assert_eq!(set_root_key(similar, "background_opacity", "0.8"), "background = 1\nbackground_opacity = 0.8\n");
    }

    #[test]
    fn default_config_round_trips_every_key() {
        let base = Config::default();
        let mut new = base.clone();
        new.theme = "tokyo-night".into();
        new.font_family = Some("Menlo".into());
        new.font_size = 15.0;
        new.line_height = 1.2;
        new.padding = 12.0;
        new.background_opacity = 0.85;
        new.background_blur = true;
        new.cursor_style = "beam".into();
        new.cursor_color = "#0099ff".into();
        new.option_as_alt = "left".into();
        new.scrollback = 20_000;
        new.notify_after_secs = f32::INFINITY;
        new.copy_on_select = true;
        new.dim_inactive_panes = false;
        new.history_menu = false;
        new.autosuggest = false;
        new.cursor_blink = false;
        new.animations = false;
        new.file_preview = false;
        new.agent_notifications = false;
        new.agent_quotas = false;
        new.agent_tools = !base.agent_tools;
        new.isolated_browser = !base.isolated_browser;
        new.update_agents = !base.update_agents;
        new.check_updates = false;
        new.restore_session = false;
        new.stream_mode = true;
        new.stream_keys = false;
        new.stream_font_size = 20.0;
        let keys = changed_keys(&base, &new);
        assert_eq!(keys.len(), 29);
        let mut text = config::default_text();
        for (k, v) in &keys {
            text = set_root_key(&text, k, v);
        }
        let parsed: Config = toml::from_str(&text).unwrap();
        assert!(changed_keys(&parsed, &new).is_empty(), "{text}");
        // No duplicate keys or added lines: all existed (or were commented out).
        assert_eq!(text.lines().count(), config::default_text().lines().count());
    }

    #[test]
    fn adjust_steps_and_clamps() {
        let mut c = Config::default();
        adjust(&mut c, Field::LineHeight, 1, &[], false);
        assert_eq!(c.line_height, 1.1);
        adjust(&mut c, Field::Padding, -20, &[], false);
        assert_eq!(c.padding, config::MIN_PADDING);
        adjust(&mut c, Field::Padding, 1, &[], false);
        assert_eq!(c.padding, config::MIN_PADDING + 1.0);
        c.background_opacity = 0.3;
        adjust(&mut c, Field::Opacity, -1, &[], false);
        assert_eq!(c.background_opacity, 0.3);
        adjust(&mut c, Field::Scrollback, 1, &[], false);
        assert_eq!(c.scrollback, 10_000);
        c.scrollback = 100_000;
        adjust(&mut c, Field::Scrollback, 1, &[], false);
        assert_eq!(c.scrollback, 100_000);
        adjust(&mut c, Field::Scrollback, 1, &[], true);
        assert_eq!(c.scrollback, 1_000);
        adjust(&mut c, Field::Cursor, -1, &[], false);
        assert_eq!(c.cursor_style, "underline");
        adjust(&mut c, Field::CursorColor, 1, &[], false);
        assert_eq!(c.cursor_color, "#0099ff");
        adjust(&mut c, Field::CursorColor, -2, &[], false);
        assert_eq!(c.cursor_color, "#ffffff");
        // Short hex counts as the same color; a custom color steps from "Theme".
        c.cursor_color = "#09F".into();
        adjust(&mut c, Field::CursorColor, 1, &[], false);
        assert_eq!(c.cursor_color, "#06b6d4");
        c.cursor_color = "#123456".into();
        adjust(&mut c, Field::CursorColor, 1, &[], false);
        assert_eq!(c.cursor_color, "#0099ff");
        let fonts = vec!["Hack".to_string(), "Menlo".to_string()];
        adjust(&mut c, Field::Font, 1, &fonts, false);
        assert_eq!(c.font_family.as_deref(), Some("Menlo"));
        adjust(&mut c, Field::Theme, 1, &[], false);
        assert_eq!(c.theme, "light");
    }

    #[test]
    fn labels() {
        assert_eq!(fmt_lines(5000), "5000 lines");
        assert_eq!(fmt_lines(100_000), "100,000 lines");
        assert_eq!(toml_float(13.0), "13.0");
        assert_eq!(toml_float(0.85), "0.85");
        assert_eq!(toml_float(f32::INFINITY), "inf");
        let mut c = Config { notify_after_secs: f32::INFINITY, ..Config::default() };
        assert_eq!(value_label(&c, Field::Notify), "Never");
        assert_eq!(value_label(&c, Field::CursorColor), "Theme");
        c.cursor_color = "#123ABC".into();
        assert_eq!(value_label(&c, Field::CursorColor), "#123abc");
        c.cursor_color = "#09f".into();
        assert_eq!(value_label(&c, Field::CursorColor), "Blue");
        c.language = "es".into();
        assert_eq!(value_label(&c, Field::Language), "Español");
    }
}
