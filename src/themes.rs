//! Built-in themes, custom theme files (`~/.config/midterm/themes/`), and system appearance
//! (for `theme = "system"`).
//!
//! Midterm's own themes are `Theme::dark()` and `Theme::light()` (`config.rs`); additional
//! built-in presets and custom theme loader live here. Custom theme files support both Midterm
//! TOML (`background = "#..."`, `palette = [...]`) and Ghostty `key = value` files
//! (`palette = 0=#...`, `cursor-color = #...`, `selection-background = #...`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::{self, Color, Theme};

static SYSTEM_DARK: AtomicBool = AtomicBool::new(true);

/// macOS appearance (updated by the window on startup and on every change).
pub fn set_system_dark(dark: bool) {
    SYSTEM_DARK.store(dark, Ordering::Relaxed);
}

pub fn system_dark() -> bool {
    SYSTEM_DARK.load(Ordering::Relaxed)
}

/// (value in config.toml, display name), in the order shown in Preferences.
pub const THEMES: &[(&str, &str)] = &[
    ("system", "System (light or dark)"),
    ("dark", "Dark"),
    ("light", "Light"),
    ("dracula", "Dracula"),
    ("nord", "Nord"),
    ("one-dark", "One Dark"),
    ("tokyo-night", "Tokyo Night"),
    ("catppuccin-mocha", "Catppuccin Mocha"),
    ("catppuccin-latte", "Catppuccin Latte"),
    ("gruvbox-dark", "Gruvbox Dark"),
    ("gruvbox-light", "Gruvbox Light"),
    ("rose-pine", "Rosé Pine"),
    ("rose-pine-dawn", "Rosé Pine Dawn"),
    ("kanagawa", "Kanagawa"),
    ("solarized-dark", "Solarized Dark"),
    ("solarized-light", "Solarized Light"),
    ("monokai-pro", "Monokai Pro"),
    ("everforest-dark", "Everforest Dark"),
    ("ayu-dark", "Ayu Dark"),
    ("github-dark", "GitHub Dark"),
    ("github-light", "GitHub Light"),
];

/// Directory for user-installed themes: `~/.config/midterm/themes/`.
pub fn custom_dir() -> PathBuf {
    config::config_dir().join("themes")
}

/// Returns all built-in themes followed by custom themes discovered in `~/.config/midterm/themes/`.
pub fn all_entries() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> =
        THEMES.iter().map(|(id, l)| ((*id).to_string(), display(id, l).to_string())).collect();
    let mut custom = list_custom_in(&custom_dir());
    crate::sort::by(&mut custom, |a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    for (id, name) in custom {
        if !out.iter().any(|(existing, _)| existing == &id) {
            out.push((id, name));
        }
    }
    out
}

fn list_custom_in(dir: &Path) -> Vec<(String, String)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if stem.is_empty() || stem.starts_with('.') {
            continue;
        }
        let id = normalize(stem);
        let label = pretty_name(stem);
        out.push((id, label));
    }
    out
}

fn pretty_name(stem: &str) -> String {
    stem.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), cs.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn label(id: &str) -> String {
    let key = normalize(id);
    if let Some((i, l)) = THEMES.iter().find(|(i, _)| *i == key) {
        return display(i, l).to_string();
    }
    if let Some((_, name)) = list_custom_in(&custom_dir()).into_iter().find(|(i, _)| *i == key) {
        return name;
    }
    id.to_string()
}

/// Display name for an entry in `THEMES`: generic ones are translated, named ones are not.
pub fn display(id: &str, name: &'static str) -> &'static str {
    use crate::i18n::{t, S};
    match id {
        "system" => t(S::ThemeSystem),
        "dark" => t(S::ThemeDark),
        "light" => t(S::ThemeLight),
        _ => name,
    }
}

fn normalize(id: &str) -> String {
    let id = id.trim().to_ascii_lowercase().replace([' ', '_'], "-");
    if id == "auto" {
        "system".into()
    } else {
        id
    }
}

/// Base theme for a name (without applying `[colors]`). Checks built-ins first, then
/// `~/.config/midterm/themes/`, falling back to dark.
pub fn base(id: &str) -> Theme {
    let norm = normalize(id);
    match norm.as_str() {
        "light" => Theme::light(),
        "system" if !system_dark() => Theme::light(),
        "dark" | "system" => Theme::dark(),
        id => SCHEMES
            .iter()
            .find(|s| s.id == id)
            .map(build)
            .or_else(|| load_custom_in(&custom_dir(), id))
            .unwrap_or_else(Theme::dark),
    }
}

/// Finds and parses a custom theme file in `dir` matching normalized `id`.
fn load_custom_in(dir: &Path, id: &str) -> Option<Theme> {
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if normalize(stem) == id {
            let text = config::read_text(&path).ok()?;
            return parse_custom(&text);
        }
    }
    None
}

/// Parses a custom theme file in either Midterm TOML format or Ghostty `key = value` format.
pub fn parse_custom(text: &str) -> Option<Theme> {
    let mut bg: Option<Color> = None;
    let mut fg: Option<Color> = None;
    let mut cursor: Option<Color> = None;
    let mut selection: Option<Color> = None;
    let mut accent: Option<Color> = None;
    let mut dark_explicit: Option<bool> = None;
    let mut palette: [Option<Color>; 16] = [None; 16];

    // First try structured TOML (supports `palette = ["#...", ...]`).
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct TomlTheme {
        dark: Option<bool>,
        background: Option<String>,
        foreground: Option<String>,
        cursor: Option<String>,
        selection: Option<String>,
        accent: Option<String>,
        palette: Option<Vec<String>>,
    }
    if let Ok(tt) = toml::from_str::<TomlTheme>(text) {
        if tt.background.is_some() || tt.foreground.is_some() || tt.palette.is_some() {
            dark_explicit = tt.dark;
            bg = tt.background.as_deref().and_then(Color::hex);
            fg = tt.foreground.as_deref().and_then(Color::hex);
            cursor = tt.cursor.as_deref().and_then(Color::hex);
            selection = tt.selection.as_deref().and_then(Color::hex);
            accent = tt.accent.as_deref().and_then(Color::hex);
            if let Some(p) = tt.palette {
                for (i, s) in p.iter().take(16).enumerate() {
                    palette[i] = Color::hex(s);
                }
            }
        }
    }

    // Also parse Ghostty / plain `key = value` lines (e.g. `palette = 0=#1e1e2e`,
    // `cursor-color = #...`, `selection-background = #...`).
    for raw in text.lines() {
        let clean = raw.trim();
        if clean.is_empty() || clean.starts_with('#') || clean.starts_with('[') {
            continue;
        }
        let Some((k, v)) = clean.split_once('=') else { continue };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        match key.as_str() {
            "background" => {
                if let Some(c) = Color::hex(val) {
                    bg = Some(c);
                }
            },
            "foreground" => {
                if let Some(c) = Color::hex(val) {
                    fg = Some(c);
                }
            },
            "cursor" | "cursor-color" => {
                if let Some(c) = Color::hex(val) {
                    cursor = Some(c);
                }
            },
            "selection" | "selection-background" => {
                if let Some(c) = Color::hex(val) {
                    selection = Some(c);
                }
            },
            "accent" => {
                if let Some(c) = Color::hex(val) {
                    accent = Some(c);
                }
            },
            "dark" => {
                if val == "true" {
                    dark_explicit = Some(true);
                } else if val == "false" {
                    dark_explicit = Some(false);
                }
            },
            "palette" => {
                // Ghostty format: `palette = 0=#1e1e2e`
                if let Some((idx, hex)) = val.split_once('=') {
                    if let (Ok(i), Some(c)) = (idx.trim().parse::<usize>(), Color::hex(hex)) {
                        if i < 16 {
                            palette[i] = Some(c);
                        }
                    }
                }
            },
            _ => {},
        }
    }

    let bg_color = bg?;
    let is_dark = dark_explicit.unwrap_or_else(|| {
        let luma = 0.2126 * bg_color.0[0] + 0.7152 * bg_color.0[1] + 0.0722 * bg_color.0[2];
        luma < 0.45
    });
    let mut t = if is_dark { Theme::dark() } else { Theme::light() };
    t.dark = is_dark;
    t.bg = bg_color;
    if let Some(c) = fg {
        t.fg = c;
    }
    t.cursor = cursor.unwrap_or(t.fg);
    t.cursor_text = t.bg;
    t.selection = selection.unwrap_or_else(|| t.bg.mix(t.fg, if is_dark { 0.20 } else { 0.14 }));
    for (i, c) in palette.into_iter().enumerate() {
        if let Some(c) = c {
            t.ansi[i] = c;
        }
    }
    let (hover, border) = if is_dark { (0.08, 0.13) } else { (0.05, 0.10) };
    t.chrome = t.bg;
    t.chrome_hover = t.bg.mix(t.fg, hover);
    t.border = t.bg.mix(t.fg, border);
    t.muted = t.fg.mix(t.bg, 0.42);
    t.accent = accent.unwrap_or(t.ansi[4]);
    t.error = t.ansi[1];
    t.success = t.ansi[2];
    t.search_match = t.ansi[3].mix(t.bg, 0.68);
    t.search_current = t.ansi[3];
    Some(t)
}

struct Scheme {
    id: &'static str,
    dark: bool,
    bg: &'static str,
    fg: &'static str,
    cursor: &'static str,
    selection: &'static str,
    ansi: [&'static str; 16],
}

fn build(s: &Scheme) -> Theme {
    let h = |x: &str| Color::hex(x).unwrap_or(Color::rgb(255, 0, 255));
    let mut t = if s.dark { Theme::dark() } else { Theme::light() };
    t.dark = s.dark;
    t.bg = h(s.bg);
    t.fg = h(s.fg);
    t.cursor = h(s.cursor);
    t.cursor_text = t.bg;
    t.selection = h(s.selection);
    t.ansi = s.ansi.map(h);
    let (hover, border) = if s.dark { (0.08, 0.13) } else { (0.05, 0.10) };
    t.chrome = t.bg;
    t.chrome_hover = t.bg.mix(t.fg, hover);
    t.border = t.bg.mix(t.fg, border);
    t.muted = t.fg.mix(t.bg, 0.42);
    t.accent = t.ansi[4];
    t.error = t.ansi[1];
    t.success = t.ansi[2];
    t.search_match = t.ansi[3].mix(t.bg, 0.68);
    t.search_current = t.ansi[3];
    t
}

const SCHEMES: &[Scheme] = &[
    Scheme {
        id: "dracula",
        dark: true,
        bg: "#282a36",
        fg: "#f8f8f2",
        cursor: "#f8f8f2",
        selection: "#44475a",
        ansi: [
            "#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2", "#6272a4",
            "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
        ],
    },
    Scheme {
        id: "nord",
        dark: true,
        bg: "#2e3440",
        fg: "#d8dee9",
        cursor: "#d8dee9",
        selection: "#434c5e",
        ansi: [
            "#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#88c0d0", "#e5e9f0", "#4c566a",
            "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4",
        ],
    },
    Scheme {
        id: "one-dark",
        dark: true,
        bg: "#282c34",
        fg: "#abb2bf",
        cursor: "#528bff",
        selection: "#3e4451",
        ansi: [
            "#3f4451", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf", "#5c6370",
            "#ef7b84", "#a8d38a", "#f0cd8c", "#74bdf5", "#d38ae8", "#66c6d1", "#ffffff",
        ],
    },
    Scheme {
        id: "tokyo-night",
        dark: true,
        bg: "#1a1b26",
        fg: "#c0caf5",
        cursor: "#c0caf5",
        selection: "#33467c",
        ansi: [
            "#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#a9b1d6", "#414868",
            "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#c0caf5",
        ],
    },
    Scheme {
        id: "catppuccin-mocha",
        dark: true,
        bg: "#1e1e2e",
        fg: "#cdd6f4",
        cursor: "#f5e0dc",
        selection: "#45475a",
        ansi: [
            "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de", "#585b70",
            "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
        ],
    },
    Scheme {
        id: "catppuccin-latte",
        dark: false,
        bg: "#eff1f5",
        fg: "#4c4f69",
        cursor: "#dc8a78",
        selection: "#ccd0da",
        ansi: [
            "#5c5f77", "#d20f39", "#40a02b", "#df8e1d", "#1e66f5", "#ea76cb", "#179299", "#acb0be", "#6c6f85",
            "#d20f39", "#40a02b", "#df8e1d", "#1e66f5", "#ea76cb", "#179299", "#bcc0cc",
        ],
    },
    Scheme {
        id: "gruvbox-dark",
        dark: true,
        bg: "#282828",
        fg: "#ebdbb2",
        cursor: "#ebdbb2",
        selection: "#504945",
        ansi: [
            "#3c3836", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984", "#928374",
            "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
        ],
    },
    Scheme {
        id: "gruvbox-light",
        dark: false,
        bg: "#fbf1c7",
        fg: "#3c3836",
        cursor: "#3c3836",
        selection: "#ebdbb2",
        ansi: [
            "#3c3836", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#7c6f64", "#928374",
            "#9d0006", "#79740e", "#b57614", "#076678", "#8f3f71", "#427b58", "#282828",
        ],
    },
    Scheme {
        id: "rose-pine",
        dark: true,
        bg: "#191724",
        fg: "#e0def4",
        cursor: "#524f67",
        selection: "#403d52",
        ansi: [
            "#26233a", "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7", "#ebbcba", "#e0def4", "#6e6a86",
            "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7", "#ebbcba", "#e0def4",
        ],
    },
    Scheme {
        id: "rose-pine-dawn",
        dark: false,
        bg: "#faf4ed",
        fg: "#575279",
        cursor: "#cecacd",
        selection: "#dfdad9",
        ansi: [
            "#f2e9e1", "#b4637a", "#286983", "#ea9d34", "#56949f", "#907aa9", "#d7827e", "#575279", "#9893a5",
            "#b4637a", "#286983", "#ea9d34", "#56949f", "#907aa9", "#d7827e", "#575279",
        ],
    },
    Scheme {
        id: "kanagawa",
        dark: true,
        bg: "#1f1f28",
        fg: "#dcd7ba",
        cursor: "#c8c093",
        selection: "#2d4f67",
        ansi: [
            "#090618", "#c34043", "#76946a", "#c0a36e", "#7e9cd8", "#957fb8", "#6a9589", "#c8c093", "#727169",
            "#e82424", "#98bb6c", "#e6c384", "#7fb4ca", "#938aa9", "#7aa89f", "#dcd7ba",
        ],
    },
    Scheme {
        id: "solarized-dark",
        dark: true,
        bg: "#002b36",
        fg: "#839496",
        cursor: "#93a1a1",
        selection: "#073642",
        ansi: [
            "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5", "#002b36",
            "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
        ],
    },
    Scheme {
        id: "solarized-light",
        dark: false,
        bg: "#fdf6e3",
        fg: "#657b83",
        cursor: "#586e75",
        selection: "#eee8d5",
        ansi: [
            "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5", "#002b36",
            "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
        ],
    },
    Scheme {
        id: "monokai-pro",
        dark: true,
        bg: "#2d2a2e",
        fg: "#fcfcfa",
        cursor: "#fcfcfa",
        selection: "#5b595c",
        ansi: [
            "#403e41", "#ff6188", "#a9dc76", "#ffd866", "#fc9867", "#ab9df2", "#78dce8", "#fcfcfa", "#727072",
            "#ff6188", "#a9dc76", "#ffd866", "#fc9867", "#ab9df2", "#78dce8", "#fcfcfa",
        ],
    },
    Scheme {
        id: "everforest-dark",
        dark: true,
        bg: "#2d353b",
        fg: "#d3c6aa",
        cursor: "#d3c6aa",
        selection: "#543a48",
        ansi: [
            "#475258", "#e67e80", "#a7c080", "#dbbc7f", "#7fbbb3", "#d699b6", "#83c092", "#d3c6aa", "#475258",
            "#e67e80", "#a7c080", "#dbbc7f", "#7fbbb3", "#d699b6", "#83c092", "#d3c6aa",
        ],
    },
    Scheme {
        id: "ayu-dark",
        dark: true,
        bg: "#0b0e14",
        fg: "#bfbdb6",
        cursor: "#e6b450",
        selection: "#1b3a5b",
        ansi: [
            "#11151c", "#ea6c73", "#7fd962", "#f9af4f", "#53bdfa", "#cda1fa", "#90e1c6", "#c7c7c7", "#686868",
            "#f07178", "#aad94c", "#ffb454", "#59c2ff", "#d2a6ff", "#95e6cb", "#ffffff",
        ],
    },
    Scheme {
        id: "github-dark",
        dark: true,
        bg: "#0d1117",
        fg: "#e6edf3",
        cursor: "#58a6ff",
        selection: "#264f78",
        ansi: [
            "#484f58", "#ff7b72", "#3fb950", "#d29922", "#58a6ff", "#bc8cff", "#39c5cf", "#b1bac4", "#6e7681",
            "#ffa198", "#56d364", "#e3b341", "#79c0ff", "#d2a8ff", "#56d4dd", "#f0f6fc",
        ],
    },
    Scheme {
        id: "github-light",
        dark: false,
        bg: "#ffffff",
        fg: "#1f2328",
        cursor: "#0969da",
        selection: "#b6e3ff",
        ansi: [
            "#24292f", "#cf222e", "#116329", "#4d2d00", "#0969da", "#8250df", "#1b7c83", "#6e7781", "#57606a",
            "#a40e26", "#1a7f37", "#633c01", "#218bff", "#a475f9", "#3192aa", "#8c959f",
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_theme_resolves() {
        for (id, _) in THEMES {
            let t = base(id);
            if !matches!(*id, "system" | "dark" | "light") {
                let s = SCHEMES.iter().find(|s| s.id == *id).expect("missing scheme");
                assert_eq!(t.bg.to_rgb(), Color::hex(s.bg).unwrap().to_rgb(), "{id}");
                assert!(s.ansi.iter().all(|c| Color::hex(c).is_some()), "{id}");
            }
        }
        assert!(SCHEMES.iter().all(|s| THEMES.iter().any(|(id, _)| *id == s.id)));
    }

    #[test]
    fn names_are_lenient() {
        assert_eq!(base("Tokyo Night").bg.to_rgb(), base("tokyo-night").bg.to_rgb());
        assert_eq!(base("Rose Pine").bg.to_rgb(), base("rose-pine").bg.to_rgb());
        assert_eq!(label("tokyo_night"), "Tokyo Night");
        assert_eq!(label("auto"), label("system"));
        assert!(base("desconocido").dark);
    }

    #[test]
    fn parses_custom_toml_and_ghostty_themes() {
        let toml_text = r##"
background = "#101018"
foreground = "#eeeeee"
cursor = "#ff00aa"
palette = ["#111111", "#ff3344"]
"##;
        let t = parse_custom(toml_text).unwrap();
        assert!(t.dark);
        assert_eq!(t.bg.to_rgb(), Color::hex("#101018").unwrap().to_rgb());
        assert_eq!(t.cursor.to_rgb(), Color::hex("#ff00aa").unwrap().to_rgb());
        assert_eq!(t.ansi[1].to_rgb(), Color::hex("#ff3344").unwrap().to_rgb());

        let ghostty_text = r##"
background = #fafafa
foreground = #222222
cursor-color = #0055ff
selection-background = #ccddee
palette = 0=#111111
palette = 4=#3366ff
"##;
        let g = parse_custom(ghostty_text).unwrap();
        assert!(!g.dark);
        assert_eq!(g.bg.to_rgb(), Color::hex("#fafafa").unwrap().to_rgb());
        assert_eq!(g.ansi[4].to_rgb(), Color::hex("#3366ff").unwrap().to_rgb());
        assert_eq!(g.accent.to_rgb(), Color::hex("#3366ff").unwrap().to_rgb());

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("my-custom.toml"), toml_text).unwrap();
        let listed = list_custom_in(dir.path());
        assert_eq!(listed, vec![("my-custom".into(), "My Custom".into())]);
        assert!(load_custom_in(dir.path(), "my-custom").is_some());
    }
}
