//! Temas incluidos y apariencia del sistema (para `theme = "system"`).
//!
//! Los temas propios de midterm son `Theme::dark()` y `Theme::light()` (config.rs);
//! aquí están el resto. Los colores de la interfaz (pestañas, bordes, acento…) se
//! derivan de la paleta de cada tema.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::{Color, Theme};

static SYSTEM_DARK: AtomicBool = AtomicBool::new(true);

/// Apariencia de macOS (la actualiza la ventana al arrancar y en cada cambio).
pub fn set_system_dark(dark: bool) {
    SYSTEM_DARK.store(dark, Ordering::Relaxed);
}

pub fn system_dark() -> bool {
    SYSTEM_DARK.load(Ordering::Relaxed)
}

/// (valor en config.toml, nombre visible), en el orden en que salen en Preferencias.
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
];

pub fn label(id: &str) -> String {
    let key = normalize(id);
    THEMES.iter().find(|(i, _)| *i == key).map(|(i, l)| display(i, l).to_string()).unwrap_or_else(|| id.to_string())
}

/// Nombre visible de una entrada de `THEMES`: los genéricos se traducen, los propios no.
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

/// Tema base para un nombre (sin aplicar `[colors]`). Un nombre desconocido usa el oscuro.
pub fn base(id: &str) -> Theme {
    match normalize(id).as_str() {
        "light" => Theme::light(),
        "system" if !system_dark() => Theme::light(),
        "dark" | "system" => Theme::dark(),
        id => SCHEMES.iter().find(|s| s.id == id).map(build).unwrap_or_else(Theme::dark),
    }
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
    // Parte de un tema propio para heredar cualquier campo que no se fije aquí.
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
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_theme_resolves() {
        for (id, _) in THEMES {
            let t = base(id);
            if !matches!(*id, "system" | "dark" | "light") {
                let s = SCHEMES.iter().find(|s| s.id == *id).expect("tema sin colores");
                assert_eq!(t.bg.to_rgb(), Color::hex(s.bg).unwrap().to_rgb(), "{id}");
                assert!(s.ansi.iter().all(|c| Color::hex(c).is_some()), "{id}");
            }
        }
        // Cada esquema está en la lista visible.
        assert!(SCHEMES.iter().all(|s| THEMES.iter().any(|(id, _)| *id == s.id)));
    }

    #[test]
    fn names_are_lenient() {
        assert_eq!(base("Tokyo Night").bg.to_rgb(), base("tokyo-night").bg.to_rgb());
        assert_eq!(label("tokyo_night"), "Tokyo Night");
        assert_eq!(label("auto"), label("system"));
        assert!(base("desconocido").dark);
    }
}
