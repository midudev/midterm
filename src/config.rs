//! Configuración (TOML) y temas.

use std::path::PathBuf;
use std::time::SystemTime;

use alacritty_terminal::vte::ansi::Rgb;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Idioma de la interfaz: "en" (por defecto) o "es". Ver `i18n`.
    pub language: String,
    /// Familia de la fuente. Por defecto, Hack en macOS y Linux o Cascadia Mono y Consolas en Windows.
    pub font_family: Option<String>,
    /// Tamaño en puntos.
    pub font_size: f32,
    /// Multiplicador del alto de línea (1.0 = el de la fuente).
    pub line_height: f32,
    /// Margen interior de cada panel, en puntos.
    pub padding: f32,
    /// Líneas de historial por panel (la memoria solo se reserva cuando se usan).
    pub scrollback: usize,
    /// "dark" o "light" (Geist de Vercel: «Vercel Dark» / «Vercel Light»).
    pub theme: String,
    /// Qué tecla Option actúa como Alt/Meta: "none", "left", "right" o "both".
    /// Con teclado español conviene "none" (Option escribe @ # | \ [ ] { } ~).
    pub option_as_alt: String,
    /// Shell a lanzar. Por defecto, $SHELL.
    pub shell: Option<String>,
    /// Integración automática con zsh (bloques de comandos).
    pub shell_integration: bool,
    /// "midterm": prompt propio con chips (carpeta, rama y cambios de git).
    /// "shell": el de tu configuración (starship, p10k…). Se aplica en los paneles nuevos.
    pub prompt: String,
    /// Atenuar los paneles que no tienen el foco.
    pub dim_inactive_panes: bool,
    /// Copiar automáticamente al seleccionar.
    pub copy_on_select: bool,
    /// Lectura del portapapeles por programas de la terminal (`OSC 52`): "ask", "allow" o "deny".
    pub clipboard_read: String,
    /// ↑ en el prompt abre el menú de historial (necesita la integración con zsh).
    pub history_menu: bool,
    /// Sugerencia semitransparente del historial mientras escribes; ⇥ o → la aceptan (zsh).
    pub autosuggest: bool,
    /// Vista previa de ficheros al pasar el ratón por una ruta.
    pub file_preview: bool,
    /// "block", "beam" o "underline".
    pub cursor_style: String,
    /// "theme": el color propio de cada tema. O un color "#rrggbb" / "#rgb" para todos.
    pub cursor_color: String,
    /// El cursor parpadea con un fundido suave (salvo que el programa lo pida fijo).
    pub cursor_blink: bool,
    /// Animaciones de la interfaz. Con false, ninguna: ni transiciones ni fundidos, hover,
    /// títulos que se deslizan o la apertura de las ventanas (ver `anim::off`); el cursor
    /// parpadea sin fundido. Los indicadores de actividad siguen girando: son un estado.
    pub animations: bool,
    /// Avisar (rebote en el Dock) cuando termina un comando largo sin la ventana enfocada.
    pub notify_after_secs: f32,
    /// Aviso de macOS cuando un agente (Claude Code…) te necesita o termina con la app en
    /// segundo plano. Con la app delante, el aviso sale dentro de la ventana.
    pub agent_notifications: bool,
    /// Consultar las cuentas y cuotas de los agentes para la barra lateral, por separado de MCP y las actualizaciones.
    pub agent_quotas: bool,
    /// Cada pocas horas, en segundo plano, cada agente instalado se actualiza con su propia
    /// orden (`claude update`, `codex update`…). Ver `updates`.
    pub update_agents: bool,
    /// Buscar versiones nuevas de Midterm en GitHub al abrir y cada pocas horas.
    pub check_updates: bool,
    /// Herramientas de midterm para los agentes (ver `mcp`): el socket y registrarse solo en los
    /// agentes instalados (`mcpsetup`).
    pub agent_tools: bool,
    /// Al salir se guardan las ventanas (y su sitio), las pestañas, los paneles y lo que se veía
    /// en cada terminal, y al abrir se recupera todo; las conversaciones de Claude Code se reanudan.
    pub restore_session: bool,
    /// Opacidad del fondo de la ventana (0.3–1.0).
    pub background_opacity: f32,
    /// Desenfocar lo que hay detrás de la ventana cuando el fondo es translúcido.
    pub background_blur: bool,
    /// Modo directo, para vídeos y directos: tapa los secretos (claves de API, valores de un
    /// .env, claves privadas), usa `stream_font_size` y enseña las teclas que pulsas.
    pub stream_mode: bool,
    /// Con el modo directo, enseñar las teclas que pulsas (el visor de abajo en el centro).
    pub stream_keys: bool,
    /// Tamaño del texto con el modo directo, en puntos (en lugar de `font_size`).
    pub stream_font_size: f32,
    pub colors: ColorOverrides,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ColorOverrides {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub cursor: Option<String>,
    pub selection: Option<String>,
    pub accent: Option<String>,
    /// 16 colores ANSI (normal 0‑7 + brillantes 8‑15).
    pub palette: Option<Vec<String>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: "en".into(),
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
            restore_session: true,
            background_opacity: 1.0,
            background_blur: false,
            stream_mode: false,
            stream_keys: true,
            stream_font_size: 18.0,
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
restore_session = true    # on quit, keep windows, tabs, panes and their scrollback; Claude Code conversations resume
background_opacity = 1.0  # 0.3–1.0; below 1 the window is translucent
background_blur = false   # macOS: blur behind the window (with opacity < 1)
stream_mode = false       # mask recognized secret patterns, enlarge text and show keystrokes according to stream_keys
stream_keys = true        # with stream_mode: show the keys you press at the bottom of the window
stream_font_size = 18.0   # text size while stream_mode is on
# Themes: "system", "dark", "light", "dracula", "nord", "one-dark", "tokyo-night",
#         "catppuccin-mocha", "catppuccin-latte", "gruvbox-dark", "gruvbox-light".

# [colors]                # on top of the Geist theme; default «Vercel Dark»
# background = "#000000"
# foreground = "#ededed"
# selection = "#2e2e2e"
# accent = "#52a9ff"
# palette = ["#1a1a1a", "#e5484d", "#63c174", "#f1a10d", "#52a9ff", "#bf7af0", "#0ac5b3", "#a0a0a0",
#            "#8f8f8f", "#fe7573", "#83e293", "#ffc983", "#97c9fe", "#d7a4ff", "#4be6d3", "#ffffff"]
"##;

/// La primera edición desde Preferencias y la apertura manual crean la misma plantilla.
pub fn default_text() -> String {
    #[cfg(windows)]
    return DEFAULT_CONFIG
        .replace(
            "# shell = \"/bin/zsh\"",
            "# shell = \"pwsh\"  # powershell, cmd, git-bash, wsl, wsl:Ubuntu or an absolute .exe path",
        )
        .replace("command blocks in zsh and bash", "command blocks in PowerShell and Git Bash");
    #[cfg(unix)]
    DEFAULT_CONFIG.to_owned()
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

/// Datos de Midterm en `~/Library/Application Support/midterm` en macOS,
/// `~/.local/share/midterm` (XDG) en Linux y `%LOCALAPPDATA%\midterm` en Windows.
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

/// El arranque y Preferencias leen el fichero en el hilo de la interfaz.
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
        // Un enlace roto a los dotfiles no es un perfil nuevo. No restablecer permisos por defecto.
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

/// Nunca exponer un TOML vacío mientras lo leen los agentes en segundo plano.
/// Si el usuario enlaza sus dotfiles se sustituye el destino, no el enlace.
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

/// Con 9 pt la primera columna queda bajo el icono de la cabecera.
pub const MIN_PADDING: f32 = 9.0;

impl Config {
    /// Margen del texto en píxeles. Es independiente del proceso para que detectar un agente
    /// no redimensione el PTY ni recoloque las líneas que ya se veían.
    pub fn grid_pad(&self, scale: f32) -> f32 {
        (self.padding * scale).round()
    }

    /// Si no existe se usan los valores por defecto. Un error no debe volver
    /// a activar integraciones que el usuario pudo haber deshabilitado.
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

    /// Crea el fichero con los valores por defecto si no existe.
    pub fn ensure_file() -> PathBuf {
        let path = config_path();
        if !path.exists() {
            let _ = replace_text(&path, None, &default_text());
        }
        path
    }

    /// Tamaño del texto sin el zoom de ⌘+ y ⌘-: el del modo directo si está activo.
    pub fn text_size(&self) -> f32 {
        if self.stream_mode {
            self.stream_font_size
        } else {
            self.font_size
        }
    }

    /// Si se enseñan las teclas pulsadas: modo directo con `stream_keys`.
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
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color(pub [f32; 4]);

impl Color {
    pub fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
    }

    /// "#rrggbb" o la forma corta "#rgb".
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

    /// Luminancia relativa (WCAG).
    fn luminance(self) -> f32 {
        let l = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * l(self.0[0]) + 0.7152 * l(self.0[1]) + 0.0722 * l(self.0[2])
    }

    /// Relación de contraste (WCAG), de 1 a 21.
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
    // Interfaz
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
        // `cursor_color` manda sobre `[colors] cursor` (que se sigue aceptando).
        let cursor = Some(cfg.cursor_color.as_str()).filter(|c| !c.trim().eq_ignore_ascii_case("theme"));
        if let Some(c) = cursor.or(o.cursor.as_deref()).and_then(Color::hex) {
            t.cursor = c;
            // El texto bajo el cursor de bloque: fondo o texto del tema, el que mejor se lea.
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

    /// Borde de lo seleccionado: la pestaña activa y la tarjeta con el foco llevan el mismo.
    pub fn selected_border(&self) -> Color {
        self.border.mix(self.fg, 0.35)
    }

    /// Geist — «Vercel Dark» (https://vercel.com/geist/terminal).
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

    /// Geist — «Vercel Light» (https://vercel.com/geist/terminal).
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

    /// Color de la paleta de 256 colores (sin aplicar sobrescrituras OSC 4).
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
        // "theme": cada tema con el suyo.
        assert_eq!(with("dark", "theme").cursor.to_rgb(), Color::hex("#0099ff").unwrap().to_rgb());
        assert_eq!(with("nord", "theme").cursor.to_rgb(), Color::hex("#d8dee9").unwrap().to_rgb());
        assert_eq!(with("light", "theme").cursor.to_rgb(), Color::hex("#24292f").unwrap().to_rgb());
        // Uno a medida vale para todos los temas, también en forma corta.
        let pink = with("nord", "#f0f");
        assert_eq!(pink.cursor.to_rgb(), Rgb { r: 255, g: 0, b: 255 });
        // Blanco sobre el tema claro: el texto del cursor de bloque pasa a ser el oscuro.
        let white = with("light", "#ffffff");
        assert_eq!(white.cursor_text.to_rgb(), white.fg.to_rgb());
        assert_eq!(with("dark", "#ffffff").cursor_text.to_rgb(), Rgb { r: 0, g: 0, b: 0 });
        // Un valor que no es un color se ignora.
        assert_eq!(with("dark", "azul").cursor.to_rgb(), Color::hex("#0099ff").unwrap().to_rgb());
        // `[colors] cursor` sigue funcionando si `cursor_color` es "theme".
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
