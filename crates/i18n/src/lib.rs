//! UI text in every supported language.
//!
//! Zero-cost by design: each language is a `static` array of `&'static str` laid out in
//! the same order as the `S` enum, so `t(S::Foo)` is one relaxed atomic load plus an
//! array index. No allocation, no hashing, no files to load, no dependencies.
//!
//! Adding a language: add a variant to `Lang` (with its config id and native name) and
//! one more column to every row of `strings!`. The macro won't compile if a row is
//! missing a column, and the tests check that placeholders (`{}`) match across languages.

#![forbid(unsafe_code)]

use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Lang {
    En,
    Es,
}

impl Lang {
    /// (config.toml id, native name), in the order shown in Preferences.
    pub const ALL: &'static [(Lang, &'static str, &'static str)] =
        &[(Lang::En, "en", "English"), (Lang::Es, "es", "Español")];

    /// Unknown ids fall back to English.
    pub fn from_id(id: &str) -> Lang {
        let id = id.trim().to_ascii_lowercase();
        let base = id.split(['-', '_']).next().unwrap_or("");
        Lang::ALL.iter().find(|(_, i, _)| *i == base).map_or(Lang::En, |(l, _, _)| *l)
    }

    /// Its id in config.toml.
    pub fn id(self) -> &'static str {
        Lang::ALL.iter().find(|(l, _, _)| *l == self).map_or("en", |(_, i, _)| i)
    }

    pub fn native_name(self) -> &'static str {
        Lang::ALL.iter().find(|(l, _, _)| *l == self).map_or("English", |(_, _, n)| n)
    }
}

static LANG: AtomicU8 = AtomicU8::new(Lang::En as u8);

pub fn set(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

/// Sets the language from a `language = "…"` value of config.toml.
pub fn set_from(id: &str) {
    set(Lang::from_id(id));
}

#[inline]
fn table() -> &'static [&'static str] {
    match LANG.load(Ordering::Relaxed) {
        x if x == Lang::Es as u8 => ES,
        _ => EN,
    }
}

/// Translated text.
#[inline]
pub fn t(s: S) -> &'static str {
    table()[s as usize]
}

/// Translated text with each `{}` replaced by the next argument (word order may differ per language).
pub fn tf(s: S, args: &[&dyn Display]) -> String {
    use std::fmt::Write;
    let text = t(s);
    let mut out = String::with_capacity(text.len() + 8 * args.len());
    let mut args = args.iter();
    let mut parts = text.split("{}");
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    for part in parts {
        if let Some(a) = args.next() {
            let _ = write!(out, "{a}");
        }
        out.push_str(part);
    }
    out
}

/// `one` if `n == 1`, otherwise `many` with `{}` = n.
pub fn plural(n: usize, one: S, many: S) -> String {
    if n == 1 {
        tf(one, &[&n])
    } else {
        tf(many, &[&n])
    }
}

macro_rules! strings {
    ($($key:ident => $en:literal, $es:literal;)*) => {
        /// A piece of UI text. Look it up with `t()` / `tf()`.
        #[derive(Clone, Copy, PartialEq, Eq)]
        // Linux has no "About" panel (nor some macOS-only strings).
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        pub enum S { $($key),* }

        // Avoids generating a `match` with hundreds of arms and storing all variant names.
        impl std::fmt::Debug for S {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(EN[*self as usize])
            }
        }

        static EN: &[&str] = &[$($en),*];
        static ES: &[&str] = &[$($es),*];

        #[cfg(test)]
        const KEYS: &[S] = &[$(S::$key),*];
    };
}

strings! {
    // ── Command palette ──
    ActNewTab => "New terminal", "Nueva terminal";
    ActNewSpace => "New space", "Nuevo espacio";
    ActNewSession => "New agent session", "Nueva sesión con un agente";
    ActSplitRight => "Split right", "Dividir a la derecha";
    ActSplitDown => "Split down", "Dividir hacia abajo";
    ActFind => "Find in output", "Buscar en la salida";
    ActSearchAgents => "Search agents", "Buscar agentes";
    ActChanges => "View changes (git diff)", "Ver cambios (git diff)";
    ActAgents => "Agents panel", "Panel de agentes";
    ActFiles => "Project files", "Ficheros del proyecto";
    ActPorts => "Ports panel (web servers)", "Panel de puertos (servidores web)";
    ActProcs => "Processes panel (CPU and memory)", "Panel de procesos (CPU y memoria)";
    ActJumpAgent => "Go to the agent that needs you", "Ir al agente que te necesita";
    ActQueuePrompt => "Queue next prompt for agent", "Encolar siguiente prompt para el agente";
    ActCopyLastOutput => "Copy last command output", "Copiar salida del último comando";
    ActCopyLastCommand => "Copy last command", "Copiar último comando";
    ActRerunLast => "Rerun last command", "Repetir último comando";
    ActPrevBlock => "Select previous block", "Seleccionar bloque anterior";
    ActNextBlock => "Select next block", "Seleccionar bloque siguiente";
    ActClear => "Clear screen and scrollback", "Limpiar pantalla e historial";
    ActNextTab => "Next space", "Espacio siguiente";
    ActPrevTab => "Previous space", "Espacio anterior";
    ActNextPane => "Next pane", "Panel siguiente";
    ActEqualizePanes => "Equalize pane sizes", "Igualar tamaño de los paneles";
    ActMaximizePane => "Maximize or restore pane", "Ampliar o restaurar el panel";
    ActFloatPane => "Float pane or put it back", "Hacer flotar el panel o devolverlo al mosaico";
    FloatNeedsAnother => "Another pane has to stay in the space", "Tiene que quedar otro panel en el espacio";
    // Tooltips for pane header buttons.
    PaneTipMaximize => "Maximize pane", "Ampliar panel";
    PaneTipRestore => "Restore pane", "Restaurar panel";
    PaneTipFloat => "Float pane", "Hacer flotar el panel";
    PaneTipDock => "Put back in the layout", "Devolver al mosaico";
    PaneTipFold => "Collapse", "Plegar";
    PaneTipUnfold => "Expand", "Desplegar";
    ActClosePane => "Close pane", "Cerrar panel";
    ActCloseTab => "Close space", "Cerrar espacio";
    ActReopenClosed => "Reopen last closed", "Reabrir lo último cerrado";
    ActNewWindow => "New window", "Nueva ventana";
    ActMoveTabToWindow => "Move tab to new window", "Mover pestaña a una ventana nueva";
    ActZoomIn => "Increase text size", "Aumentar texto";
    ActZoomOut => "Decrease text size", "Reducir texto";
    ActZoomReset => "Reset text size", "Tamaño de texto original";
    ActToggleTheme => "Toggle light/dark theme", "Cambiar tema claro/oscuro";
    ActToggleStream => "Toggle stream mode (hide secrets, show keys)", "Modo directo (tapar secretos, enseñar teclas)";
    ActToggleStreamKeys => "Show/hide keystrokes (stream mode)", "Enseñar/ocultar las teclas (modo directo)";
    ActSelectAll => "Select all", "Seleccionar todo";
    ActToggleFullscreen => "Toggle full screen", "Pantalla completa";
    ActPreferences => "Preferences: theme, font, size…", "Preferencias: tema, fuente, tamaño…";
    ActOpenConfig => "Edit config.toml", "Editar config.toml";
    ActReloadConfig => "Reload configuration", "Recargar configuración";
    ActQuit => "Quit", "Salir";
    PaletteHistoryHint => "history", "historial";
    PaletteTasksHeader => "PROJECT TASKS", "TAREAS DEL PROYECTO";
    PaletteCommandsHeader => "COMMANDS", "COMANDOS";
    PalettePlaceholder => "Type a task, command or search history…", "Escribe una tarea, comando o busca en el historial…";

    // ── Quick permission approval on notices ──
    NoticeApprove => "Approve", "Aprobar";
    NoticeReject => "Reject", "Rechazar";
    NoticeApproved => "Approved · {}", "Aprobado · {}";
    NoticeRejected => "Rejected · {}", "Rechazado · {}";
    NoticeAskBash => "Run command?", "¿Ejecutar comando?";
    NoticeAskEdit => "Edit file?", "¿Editar archivo?";
    NoticeAskWrite => "Write file?", "¿Escribir archivo?";
    NoticeAskRead => "Read file?", "¿Leer archivo?";
    NoticeAskFetch => "Fetch URL?", "¿Consultar URL?";
    NoticeAskNetwork => "Allow network access?", "¿Permitir acceso de red?";
    NoticeAskPlan => "Approve plan?", "¿Aprobar el plan?";
    NoticeAskTrust => "Trust this folder?", "¿Confiar en esta carpeta?";
    NoticeAskTool => "Allow {}?", "¿Permitir {}?";
    NoticeAskClipboard => "Read clipboard?", "¿Leer el portapapeles?";
    NoticeClipboardDetail => "A program in this terminal wants to read your clipboard.", "Un programa en este terminal quiere leer tu portapapeles.";
    NoticeAlwaysAllow => "Always allow in all panes", "Permitir siempre en todos los paneles";
    NoticeClipboardAllowed => "Clipboard shared", "Portapapeles compartido";
    NoticeClipboardAlwaysAllowed => "Clipboard access allowed (won't ask again)", "Lectura del portapapeles permitida siempre";
    NoticeClipboardDenied => "Clipboard access denied", "Lectura del portapapeles rechazada";

    // ── An agent has updated itself ──
    NewsUpdatedTo => "Updated to version {}", "Actualizado a la versión {}";
    NewsTitle => "{} {} is out", "Ya tienes {} {}";
    NewsMore1 => "1 more change", "1 cambio más";
    NewsMoreN => "{} more changes", "{} cambios más";
    NewsOpen => "What's new", "Ver novedades";

    // ── Prompt queue ──
    QueueHeader => "Queued prompts ({}/{})", "Cola de prompts ({}/{})";
    QueueAdd => "+ Queue", "+ Encolar";
    QueuePlaceholder => "Queue next message for when the agent finishes… (Enter)", "Encola el siguiente mensaje para cuando termine… (Enter)";
    QueueSent => "Sent queued prompt ({} left)", "Prompt de la cola enviado (quedan {})";
    QueueFull => "Prompt queue is full (max 3)", "La cola está llena (máx. 3)";

    // ── Diff review & hunk actions ──
    DiffComment => "comment", "comentar";
    DiffStageHunk => "stage hunk", "aceptar hunk";
    DiffDiscardHunk => "discard hunk", "descartar hunk";
    DiffCommentPlaceholder => "Write a review comment for the agent… (Enter to save, Esc to cancel)", "Escribe un comentario para el agente… (Enter guardar, Esc cancelar)";
    DiffReviewChip => "{} comments · ⌘⏎ send", "{} comentarios · ⌘⏎ enviar";
    DiffReviewChipOne => "1 comment · ⌘⏎ send", "1 comentario · ⌘⏎ enviar";
    DiffReviewSent => "Sent {} review comments to agent", "{} comentarios enviados al agente";
    DiffHunkStaged => "Hunk staged", "Hunk aceptado (staged)";
    DiffHunkDiscarded => "Hunk discarded", "Hunk descartado";
    DiffRepoFilter => "This repository runs its own Git filter on this file. Use git in the terminal.", "Este repositorio aplica su propio filtro de Git a este fichero. Usa git en la terminal.";
    DiffNotUtf8 => "This file isn't UTF-8 and would be damaged. Use git in the terminal.", "Este fichero no está en UTF-8 y se estropearía. Usa git en la terminal.";
    DiffDiscardAgain => "again to discard this hunk for good", "otra vez para descartar este hunk del todo";
    DiffTrashAgain => "again to move this file to the Trash", "otra vez para llevar este fichero a la papelera";
    DiffKeep => "keep it", "dejarlo";
    DiffTrashed => "{} moved to the Trash", "{} está en la papelera";
    DiffTrashFailed => "Couldn't move {} to the Trash: {}", "No se ha podido llevar {} a la papelera: {}";
    DiffNoAgent => "No agent running in this tab to send the review to", "No hay ningún agente en marcha en esta pestaña al que enviar la revisión";
    AgentAnswerFirst => "Not sent: answer the agent's request first", "No se ha enviado: responde antes a lo que pide el agente";
    AgentMayAsk => "Not sent: the agent seems to be asking something. If it isn't, send it again", "No se ha enviado: parece que el agente pregunta algo. Si no es así, vuelve a enviarlo";

    // ── Click-to-Prompt (browser picker) ──
    WebPickActive => "Click an element or drag a box on the page (Esc to cancel)", "Haz clic en un elemento o dibuja una caja en la página (Esc para cancelar)";
    WebPickNote => "Note for the agent… (Enter to send, Esc to cancel)", "Nota para el agente… (Enter para enviar, Esc para cancelar)";
    WebPickSent => "Selection sent to agent", "Selección enviada al agente";
    WebPickQueued => "The agent is waiting for your answer: the selection is queued", "El agente espera tu respuesta: la selección queda en la cola";
    WebPickNoAgent => "No agent running in this tab to receive the selection", "No hay ningún agente en marcha en esta pestaña para recibir la selección";

    // ── Find in output ──
    SearchPlaceholder => "Find in output", "Buscar en la salida";
    SearchPosition => "{} of {}", "{} de {}";
    SearchNoResults => "No results", "Sin resultados";

    // ── Preferences ──
    PrefsTitle => "Preferences", "Preferencias";
    SecGeneral => "General", "General";
    SecAppearance => "Appearance", "Apariencia";
    SecTerminal => "Terminal", "Terminal";
    SecStream => "Streaming", "Directo";
    SecAdvanced => "Advanced", "Avanzado";
    FieldLanguage => "Language", "Idioma";
    FieldTheme => "Theme", "Tema";
    FieldFont => "Font", "Fuente";
    FieldFontSize => "Font size", "Tamaño de fuente";
    FieldLineHeight => "Line height", "Interlineado";
    FieldPadding => "Padding", "Margen interior";
    FieldCursor => "Cursor", "Cursor";
    FieldCursorColor => "Cursor color", "Color del cursor";
    FieldCursorBlink => "Blinking cursor", "Cursor parpadeante";
    FieldAnimations => "Animations", "Animaciones";
    FieldOpacity => "Background opacity", "Opacidad del fondo";
    FieldBlur => "Blur background", "Desenfocar el fondo";
    FieldScrollback => "Scrollback per pane", "Historial por panel";
    FieldOptionAsAlt => "Option as Alt", "Option como Alt";
    FieldCopyOnSelect => "Copy on select", "Copiar al seleccionar";
    FieldClipboardRead => "Clipboard read (OSC 52)", "Lectura del portapapeles (OSC 52)";
    FieldDimInactive => "Dim inactive panes", "Atenuar paneles inactivos";
    FieldHistoryMenu => "History on ↑", "Historial con ↑";
    FieldAutosuggest => "Suggestions as you type", "Sugerencias al escribir";
    FieldFilePreview => "File preview on hover", "Vista previa de ficheros";
    FieldNotify => "Notify when done", "Avisar al terminar";
    FieldAgentNotify => "Agent notifications", "Avisos de los agentes";
    FieldAgentQuotas => "Agent quotas", "Cuotas de los agentes";
    HelpAgentQuotas => "Checks your remaining quota with each provider.",
        "Consulta con cada proveedor cuánta cuota te queda.";
    FieldUpdateAgents => "Keep agents updated", "Agentes al día";
    FieldAgentTools => "Agent tools (MCP)", "Herramientas MCP";
    HelpAgentTools => "Lets agents read other panes and control the built-in browser.",
        "Permite a los agentes leer otros paneles y usar el navegador integrado.";
    FieldIsolatedBrowser => "Isolated browser", "Navegador aislado";
    HelpIsolatedBrowser => "The built-in browser ignores your saved logins and forgets new ones when you close it.",
        "El navegador integrado no usa tus sesiones guardadas y olvida las nuevas al cerrarlo.";
    FieldRestoreSession => "Restore session", "Recuperar la sesión";
    FieldStreamMode => "Stream mode", "Modo directo";
    FieldStreamFontSize => "Font size when streaming", "Tamaño en directo";
    FieldStreamKeys => "Show keystrokes", "Enseñar las teclas";
    FieldOpenFile => "Edit config.toml", "Editar config.toml";
    HelpLanguage => "Menus, panels and messages of the app.", "Menús, paneles y mensajes de la app.";
    HelpTheme => "“System” follows macOS light or dark mode.", "«Sistema» sigue el modo claro u oscuro de macOS.";
    HelpFont => "Installed monospace fonts; Hack is bundled.", "Monoespaciadas instaladas; Hack viene incluida.";
    HelpFontSize => "⌘+ and ⌘- aren't saved; this value is.", "⌘+ y ⌘- no se guardan; este valor sí.";
    HelpLineHeight => "Height of each line relative to the font's.", "Alto de cada línea respecto al de la fuente.";
    HelpPadding => "Space between the text and the pane edge.", "Espacio entre el texto y el borde del panel.";
    HelpCursor => "Cursor shape unless the program asks for another.", "Forma del cursor si el programa no pide otra.";
    HelpCursorColor => "“Theme” uses each theme's own color.", "«Del tema» usa el color propio de cada tema.";
    HelpCursorBlink => "Smooth fade; stops after 30 s idle.", "Con un fundido suave; para tras 30 s sin actividad.";
    HelpAnimations => "Off: nothing moves or fades; everything changes at once.", "Sin ellas, nada se mueve ni se funde: todo cambia de golpe.";
    HelpOpacity => "Below 100 % you can see what's behind.", "Por debajo de 100 % se ve lo que hay detrás.";
    HelpBlur => "Only noticeable with opacity below 100 %.", "Solo se nota con opacidad por debajo de 100 %.";
    HelpScrollback => "Uses memory as it fills: ~24 bytes per cell.", "Ocupa memoria al llenarse: ~24 bytes por celda.";
    HelpOptionAsAlt => "“No” keeps Option for symbols: @ # | \\ [ ]", "«No» con teclado español: Option escribe @ # | \\ [ ]";
    HelpCopyOnSelect => "Copies to the clipboard as soon as you release the mouse.", "Copia al portapapeles en cuanto sueltas el ratón.";
    HelpClipboardRead => "Controls clipboard reads via OSC 52 in all panes. Choose Ask to approve each read.", "Controla la lectura por OSC 52 en todos los paneles. Elige Preguntar para autorizar cada lectura.";
    HelpDimInactive => "Darkens unfocused panes when there are several.", "Oscurece los paneles sin foco cuando hay varios.";
    HelpHistoryMenu => "↑ at the prompt opens your history, filtered by what you typed.", "↑ en el prompt abre tu historial, filtrado por lo escrito.";
    HelpAutosuggest => "Faded hint from your history; ⇥ or → accepts it (new panes).", "Sugerencia tenue de tu historial; ⇥ o → la aceptan (paneles nuevos).";
    HelpFilePreview => "Hover a path to peek at it; click to enter or open it.", "Pasa el ratón por una ruta para verla; clic para entrar o abrirla.";
    HelpNotify => "Bounces the Dock if a long command ends while unfocused.", "Rebota el Dock si un comando largo acaba sin foco.";
    HelpAgentNotify => "macOS notification when an agent needs you or finishes.", "Aviso de macOS cuando un agente te necesita o termina.";
    HelpUpdateAgents => "Installed agents update themselves in the background every six hours.",
        "Cada agente instalado se actualiza en segundo plano cada seis horas.";
    HelpRestoreSession => "Reopens windows, tabs and their output; Claude Code resumes.", "Reabre ventanas, pestañas y su salida; Claude Code se reanuda.";
    HelpStreamMode => "Hides secrets and .env values, enlarges text, shows keystrokes.", "Tapa claves y valores de .env, agranda el texto y enseña tus teclas.";
    HelpStreamFontSize => "Replaces Font size while stream mode is on.", "Sustituye al tamaño de fuente con el modo directo.";
    HelpStreamKeys => "With stream mode, the keys you press appear at the bottom.", "Con el modo directo, las teclas que pulsas salen abajo.";
    StreamOn => "Stream mode on: secrets are hidden", "Modo directo activado: secretos tapados";
    StreamOff => "Stream mode off", "Modo directo desactivado";
    StreamKeysOn => "Keystrokes shown", "Teclas a la vista";
    StreamKeysOff => "Keystrokes hidden", "Teclas ocultas";
    HelpOpenFile => "Custom colors, shell and every other option.", "Colores a medida, shell y el resto de opciones.";
    CursorBlock => "Block", "Bloque";
    CursorBeam => "Bar", "Barra";
    CursorUnderline => "Underline", "Subrayado";
    ColorTheme => "Theme", "Del tema";
    ColorBlue => "Blue", "Azul";
    ColorCyan => "Cyan", "Cian";
    ColorGreen => "Green", "Verde";
    ColorYellow => "Yellow", "Amarillo";
    ColorOrange => "Orange", "Naranja";
    ColorRed => "Red", "Rojo";
    ColorPink => "Pink", "Rosa";
    ColorPurple => "Purple", "Morado";
    ColorWhite => "White", "Blanco";
    AltNone => "No", "No";
    AltLeft => "Left Option", "Option izquierda";
    AltRight => "Right Option", "Option derecha";
    AltBoth => "Both", "Las dos";
    ClipboardReadAsk => "Ask", "Preguntar";
    ClipboardReadAllow => "Always allow", "Permitir siempre";
    ClipboardReadDeny => "Deny", "Rechazar";
    ThousandsSep => ",", " ";
    LinesN => "{} lines", "{} líneas";
    NotifyNever => "Never", "Nunca";
    NotifyAfter => "After {} s", "Tras {} s";
    FontBundled => "{} (bundled)", "{} (incluida)";
    ThemeSystem => "System (light or dark)", "Sistema (claro u oscuro)";
    ThemeDark => "Dark", "Oscuro";
    ThemeLight => "Light", "Claro";
    PickerCount => "{} of {}", "{} de {}";
    PickerFilter => "Type to filter…", "Escribe para filtrar…";
    PickerEmpty => "No results", "Sin resultados";
    PickerCurrent => "current", "actual";
    PickerHint => "↑↓ preview · ↩ choose · Esc back", "↑↓ probar · ↩ elegir · Esc volver";
    HintToggle => "↩ toggle", "↩ cambiar";
    HintAdjust => "← → adjust", "← → ajustar";
    HintChoice => "← → change", "← → cambiar";
    HintList => "↩ list · ← →", "↩ lista · ← →";
    HintOpen => "↩ open", "↩ abrir";
    SaveConfigBroken => "config.toml has errors: fix them to save", "config.toml tiene errores: corrígelo para poder guardar";
    SaveFailed => "Couldn't save: {}", "No se pudo guardar: {}";
    SaveWriteFailed => "Couldn't save config.toml: {}", "No se pudo guardar config.toml: {}";

    // ── Toasts and errors ──
    ShellFailed => "Couldn't start the shell: {}", "No se pudo abrir la shell: {}";
    SessionRestored => "Restored session · {}", "Sesión recuperada · {}";
    SessionIncompatible => "Incompatible session version. Session saving paused.", "Versión de sesión incompatible. Guardado de sesión en pausa.";
    SessionSetAside => "Session not restored: the last starts crashed with it. Kept in {}", "Sesión no recuperada: con ella se cerraban los últimos arranques. Guardada en {}";
    SessionUnreadable => "Couldn't read session.toml. Session saving paused.", "No se pudo leer session.toml. Guardado de sesión en pausa.";
    SessionDate => "%Y-%m-%d %H:%M", "%d/%m/%Y %H:%M";
    ConfigReloaded => "Configuration reloaded", "Configuración recargada";
    ConfigApplied => "Configuration applied", "Configuración aplicada";
    BlocksNeedZsh => "Blocks need the zsh integration", "Los bloques necesitan la integración con zsh";
    OutputCopied1 => "Output copied · {} line", "Salida copiada · {} línea";
    OutputCopiedN => "Output copied · {} lines", "Salida copiada · {} líneas";
    CommandCopied => "Command copied", "Comando copiado";
    NoFinishedCommand => "No finished command yet", "No hay ningún comando terminado";
    NoPreviousCommand => "No previous command", "No hay ningún comando anterior";
    CommandRunningCopied => "A command is running: copied to the clipboard", "Hay un comando en curso: copiado al portapapeles";
    PathCopied => "Copied: {}", "Copiado: {}";
    WindowFailed => "couldn't create the window", "no se pudo crear la ventana";
    RendererFailed => "Can't draw the window ({})", "No se puede pintar la ventana ({})";
    NoMonospaceFont => "no monospace font found", "no se encontró ninguna fuente monoespaciada";
    StartFailed => "couldn't start: {}", "no se pudo iniciar: {}";
    CliHelp => "Usage: midterm [--cwd <directory>] [--diff] [--agents] [--ports] [--procs]\n       midterm mcp\n\n  --diff    also opens the changes panel (git diff)\n  --agents  also opens the agents panel\n  --ports   also opens the ports panel (web servers)\n  --procs   also opens the processes panel (CPU and memory)\n  --licenses  show application and bundled asset licenses\n  mcp       MCP server (stdio) for the coding agents running in midterm",
        "Uso: midterm [--cwd <directorio>] [--diff] [--agents] [--ports] [--procs]\n     midterm mcp\n\n  --diff    abre también el panel de cambios (git diff)\n  --agents  abre también el panel de agentes\n  --ports   abre también el panel de puertos (servidores web)\n  --procs   abre también el panel de procesos (CPU y memoria)\n  --licenses  muestra las licencias de la aplicación y sus recursos\n  mcp       servidor MCP (stdio) para los agentes que corren en midterm";

    // ── Command blocks ──
    BlockRunning => "● running", "● en curso";

    // ── History menu ──
    JustNow => "just now", "ahora mismo";
    MinutesAgo => "{} min ago", "hace {} min";
    HourAgo => "1 hour ago", "hace 1 hora";
    HoursAgo => "{} hours ago", "hace {} horas";
    DayAgo => "1 day ago", "hace 1 día";
    DaysAgo => "{} days ago", "hace {} días";
    WeekAgo => "1 week ago", "hace 1 semana";
    WeeksAgo => "{} weeks ago", "hace {} semanas";
    MonthAgo => "1 month ago", "hace 1 mes";
    MonthsAgo => "{} months ago", "hace {} meses";
    YearAgo => "1 year ago", "hace 1 año";
    YearsAgo => "{} years ago", "hace {} años";
    HistToNavigate => "to navigate", "para navegar";
    HistToClose => "to close", "para cerrar";
    HistEmpty => "History is empty", "El historial está vacío";
    HistNoMatch => "Nothing in history contains “{}”", "Nada en el historial contiene «{}»";
    HistTitle => "HISTORY", "HISTORIAL";
    HistCount => "{} of {}", "{} de {}";
    HistRun => "run", "ejecutar";
    HistEdit => "edit", "editar";

    // ── Branches (click on the prompt's branch chip) ──
    BranchSearch => "Switch branch…", "Cambiar de rama…";
    BranchNoMatch => "No branch contains “{}”", "Ninguna rama contiene «{}»";
    BranchNone => "No other branches", "No hay más ramas";

    // ── Changes (git diff) ──
    GitMissing => "Couldn’t find Git. Check your installation and PATH.", "No se encuentra Git. Comprueba la instalación y el PATH.";
    GitMissingMac => "git isn't available (install the Command Line Tools)", "git no está disponible (instala las Command Line Tools)";
    NotARepo => "Not a git repository", "No es un repositorio git";
    GitBusy => "Git is still working on the previous command", "Git todavía está con la orden anterior";
    GitRunning => "Running git…", "Ejecutando git…";
    DiffRepoFilters => "This repository runs its own Git filters. Use git in the terminal.", "Este repositorio aplica sus propios filtros de Git. Usa git en la terminal.";
    GitTimeout => "Git is not responding: is the disk available?", "Git no responde: ¿está disponible el disco?";
    LargeFile => "Large file ({} MB)", "Fichero grande ({} MB)";
    BinaryFile => "Binary file", "Fichero binario";
    EmptyFile => "Empty file", "Fichero vacío";
    RenamedUnchanged => "Renamed without changes", "Renombrado sin cambios";
    NoContentChanges => "No content changes", "Sin cambios en el contenido";
    ModeChange => "Permissions", "Permisos";
    FileLoading => "Loading file…", "Cargando fichero…";
    BranchesLoading => "Loading branches…", "Cargando ramas…";
    DiffLoading => "Loading changes…", "Cargando cambios…";
    DiffClean => "No changes", "Sin cambios";
    DiffCleanDetail => "The working tree is clean", "El árbol de trabajo está limpio";
    UnchangedLine1 => "1 unchanged line", "1 línea sin cambios";
    UnchangedLinesN => "{} unchanged lines", "{} líneas sin cambios";
    NothingToShow => "Nothing to show", "Sin cambios que mostrar";
    Files1 => "1 file", "1 fichero";
    FilesN => "{} files", "{} ficheros";
    Line1 => "1 line", "1 línea";
    DiffTitle => "Changes", "Cambios";
    DiffFiles => "Files", "Ficheros";
    DiffScroll => "scroll", "desplazar";
    DiffHunk => "change", "cambio";
    DiffDock => "dock", "acoplar";
    DiffExpand => "expand", "ampliar";
    DiffReload => "reload", "recargar";
    DiffClose => "close", "cerrar";
    DiffEdit => "edit", "editar";
    DiffDone => "done", "terminar";
    DiffSave => "save", "guardar";
    CodeSyntax => "Syntax error", "Error de sintaxis";
    CodeExpected => "Expected ‘{}’", "Se esperaba «{}»";
    CodeSuggest => "suggest", "sugerir";
    CodeProblem => "{} problem", "{} problema";
    CodeProblems => "{} problems", "{} problemas";
    DiffRedo => "redo", "rehacer";
    DiffUndo => "undo", "deshacer";
    DiffEditing => "editing", "editando";
    DiffFind => "find", "buscar";
    DiffFindNext => "next", "siguiente";
    DiffFindPrev => "previous", "anterior";
    FileFindPlaceholder => "Find in file", "Buscar en el fichero";
    DiffUnsaved => "unsaved", "sin guardar";
    DiffChangedOnDisk => "{} changed on disk. Use Save to overwrite it.", "{} ha cambiado en disco. Pulsa Guardar para sobrescribirlo.";
    DiffDeletedOnDisk => "{} was deleted. Use Save to recreate it.", "Se ha borrado {}. Pulsa Guardar para volver a crearlo.";
    DiffSaveFailed => "Couldn't save {}: {}", "No se ha podido guardar {}: {}";
    DiffOriginalKept => "{}. The original is in {}", "{}. El original está en {}";
    DiffQuitAgain => "{} · quit again to leave and keep a copy", "{} · vuelve a salir para irte y guardar una copia";
    DiffRescued => "Unsaved work kept: {} (in {})", "Trabajo sin guardar conservado: {} (en {})";
    DiffCantEdit => "Can't edit {}: {}", "No se puede editar {}: {}";
    DiffStale => "{} has changed: reloading", "{} ha cambiado: recargando";
    StatusNew => "new", "nuevo";
    StatusUntracked => "untracked", "sin seguimiento";
    StatusDeleted => "deleted", "eliminado";
    StatusRenamed => "renamed", "renombrado";

    // ── File preview on hover ──
    PeekFolder => "Folder", "Carpeta";
    PeekItem1 => "1 item", "1 elemento";
    PeekItemsN => "{} items", "{} elementos";
    PeekMore => "{} more", "{} más";
    PeekEmptyFolder => "Empty folder", "Carpeta vacía";
    PeekUnreadable => "Can't read it", "No se puede leer";
    PeekText => "Text", "Texto";
    PeekImage => "{} image", "Imagen {}";
    PeekVideo => "{} video", "Vídeo {}";
    PeekAudio => "{} audio", "Audio {}";
    PeekDocument => "{} document", "Documento {}";
    PeekFont => "{} font", "Fuente {}";
    PeekArchive => "{} archive", "Archivo {}";
    PeekApp => "Application", "Aplicación";
    PeekBytes => "{} bytes", "{} bytes";
    DecimalPoint => ".", ",";
    // ── Smart panels (agents and ports) ──
    SmartAgents => "Agents", "Agentes";
    SmartPorts => "Ports", "Puertos";
    SmartProcs => "Processes", "Procesos";
    SmartWaiting1 => "1 waiting for you", "1 te espera";
    SmartWaitingN => "{} waiting for you", "{} te esperan";
    SmartWorking1 => "1 working", "1 trabajando";
    SmartWorkingN => "{} working", "{} trabajando";
    SmartServers1 => "1 web server", "1 servidor web";
    SmartServersN => "{} web servers", "{} servidores web";
    SmartHintSelect => "select", "elegir";
    SmartHintGo => "go", "ir";
    SmartHintInterrupt => "stop", "detener";
    SmartHintArchive => "archive", "archivar";
    SmartTipGo => "Go to agent", "Ir al agente";
    SmartTipStop => "Stop", "Detener";
    SmartTipArchive => "Archive", "Archivar";
    SmartTipNewHere => "New session in this folder", "Nueva sesión en esta carpeta";
    SmartHintBack => "back", "volver";
    SmartHintOpen => "open", "abrir";
    SmartHintCopy => "copy", "copiar";
    SmartHintStop => "stop", "parar";
    SmartHintOthers => "others", "otros";
    SmartHintReload => "reload", "recargar";
    SmartHintSort => "sort", "ordenar";
    SmartNoAgents => "No agents running", "Ningún agente en marcha";
    SmartNoAgentsDetail => "Start Claude Code, Codex, Gemini… in any tab", "Abre Claude Code, Codex, Gemini… en cualquier pestaña";
    SmartSubagents1 => "1 subagent", "1 subagente";
    SmartSubagentsN => "{} subagents", "{} subagentes";
    SmartPortsLoading => "Looking for servers…", "Buscando servidores…";
    SmartNoServers => "No web servers running", "Ningún servidor web en marcha";
    SmartStopping => "Stopping…", "Parando…";
    SmartOnNetwork => "on the network", "visible en la red";
    SmartOthers1 => "1 more port (not web)", "1 puerto más (no web)";
    SmartOthersN => "{} more ports (not web)", "{} puertos más (no web)";
    SmartStopped => "Stopped :{} ({})", "Parado :{} ({})";
    SmartStopFailed => "Couldn't stop :{}", "No se ha podido parar :{}";
    SmartProcsLoading => "Reading processes…", "Leyendo procesos…";
    SmartProcsSearch => "Search…", "Buscar…";
    SmartProcsSearch1 => "Search 1 process…", "Buscar en 1 proceso…";
    SmartProcsSearchN => "Search {} processes…", "Buscar en {} procesos…";
    SmartNoProcsMatch => "No process matches “{}”", "Ningún proceso coincide con «{}»";
    SmartColMem => "Memory", "Memoria";
    SmartColTime => "Time", "Tiempo";
    SmartProcsCpu => "CPU {}", "CPU {}";
    SmartProcsMem => "RAM {}/{} GB", "RAM {}/{} GB";
    SmartProcSuspended => "suspended", "detenido";
    SmartProcStopped => "Stopped {} ({})", "Parado {} ({})";
    SmartProcStopFailed => "Couldn't stop {}", "No se ha podido parar {}";
    SmartProcProtected => "{} can't be stopped from here", "{} no se puede parar desde aquí";
    SmartNoAgentWaiting => "No agent needs you", "Ningún agente te necesita";
    SmartDoneIn => "Done in {}", "Ha terminado en {}";
    SmartFailedIn => "Failed after {}", "Ha fallado tras {}";
    AgentNeedsPermission => "Needs your permission", "Necesita tu permiso";
    AgentNeedsAnswer => "Waiting for your answer", "Espera tu respuesta";
    AgentNeedsLogin => "Needs you to sign in", "Necesita que inicies sesión";
    AgentWorking => "Working", "Trabajando";
    AgentActive => "Active", "Activo";
    AgentDone => "Done", "Ha terminado";
    AgentFailed => "Failed", "Ha fallado";
    AgentIdle => "Waiting for your message", "Espera tu mensaje";
    AgentQuiet => "Idle", "En reposo";
    HomeTab => "New session", "Nueva sesión";
    SpaceEmpty => "New space", "Nuevo espacio";
    SideSearch => "Search agents", "Buscar agentes";
    SideNoMatches => "No agents match", "Ningún agente coincide";
    SideFilterAll => "All", "Todos";
    SideFilterWaiting => "Waiting", "Esperan";
    SideFilterWorking => "Working", "Trabajan";
    SideHide => "Hide agents", "Ocultar agentes";
    SideShow => "Show agents", "Mostrar agentes";
    SideNewSession => "New session", "Nueva sesión";
    SideNewProject => "New project…", "Proyecto nuevo…";
    UsageWeekly => "available this week", "disponible esta semana";
    UsageMonthly => "available this month", "disponible este mes";
    UsageUsed => "{}% used", "{} % usado";
    UsageResets => "Resets {}", "Se renueva el {}";
    UsageResetFormat => "%b %d · %H:%M", "%d/%m · %H:%M";
    UsageUnavailable => "Plan allowance unavailable", "Cuota del plan sin datos";
    UsageSignedIn => "Signed in", "Sesión iniciada";
    UsagePaceEarly => "Too early to tell the pace", "Aún es pronto para ver el ritmo";
    UsagePaceLasts => "At this pace, {}% used by the reset", "A este ritmo, {} % gastado al renovarse";
    UsagePaceRunsOut => "At this pace it runs out {}", "A este ritmo se agota el {}";
    UsageDays => "SMTWTFS", "DLMXJVS";
    UsageCredits => "Usage credits", "Créditos de uso";
    UsageCreditsOn => "On", "Activos";
    UsageCreditsOff => "Off", "Desactivados";
    UsageCreditsEmpty => "Out of credits", "Sin saldo";
    UsageCreditsCapped => "Limit reached", "Límite alcanzado";
    UsageCreditsOf => "{} of {} this month", "{} de {} este mes";
    UsageCreditsNoLimit => "{} this month · no limit", "{} este mes · sin límite";
    UsageCreditsLeft => "{} left", "Quedan {}";
    UsageMoney => "¤{}", "{} ¤";
    UsageDecimal => ".", ",";
    SideArchived => "Archived", "Archivadas";
    SideFiles => "Files", "Ficheros";
    SideShowFiles => "Project files", "Ficheros del proyecto";
    SideSearchFiles => "Search files", "Buscar ficheros";
    SideFoldAll => "Collapse folders", "Plegar las carpetas";
    SideNoFolder => "No folder", "Sin carpeta";
    SideNoFolderDetail => "Open a terminal to see its files", "Abre un terminal para ver sus ficheros";
    SideEmptyFolder => "Empty folder", "Carpeta vacía";
    SideFolderError => "Can't read this folder", "No se puede leer esta carpeta";
    SideNoFileMatches => "No file matches", "Ningún fichero coincide";
    SideFilesLoading => "Looking for files…", "Buscando ficheros…";
    SideShowArchived => "Archived conversations", "Conversaciones archivadas";
    SideBackToAgents => "Back to agents", "Volver a los agentes";
    SideSearchArchived => "Search archived", "Buscar en archivadas";
    SideNoArchived => "No archived conversations", "No hay conversaciones archivadas";
    SideNoArchivedDetail => "Agents you close end up here, or hover one and click the box", "Los agentes que cierras acaban aquí, o pasa el ratón por uno y pulsa la caja";
    SideNoArchivedMatches => "No archived conversation matches", "Ninguna conversación archivada coincide";
    SideRestore => "Restore", "Recuperar";
    SideDelete => "Delete permanently", "Borrar definitivamente";
    SideEmptyArchive => "Delete all permanently", "Borrar todas definitivamente";
    SideEmptyConfirm => "Click again to delete them all", "Pulsa otra vez para borrarlas todas";
    ArchiveRestored => "Archived conversation · {}", "Conversación archivada · {}";
    ClosedRestored => "Closed · {}", "Cerrado · {}";
    ArchiveFailed => "Couldn't archive: {}", "No se ha podido archivar: {}";
    HomeTitleBefore => "What should we build in ", "¿Qué construimos en ";
    HomeTitleAfter => "?", "?";
    HomeTitleAlone => "What should we build?", "¿Qué construimos?";
    HomeOpenTerminal => "Open terminal", "Abrir terminal";
    HomeFullAccess => "Full access", "Acceso total";
    HomeAskFirst => "Ask before acting", "Pregunta antes";
    HomeChooseFolder => "Choose folder…", "Elegir carpeta…";
    HomeModelDefault => "Default", "Por defecto";
    HomeModelsLoading => "Loading models…", "Cargando modelos…";
    HomeListening => "Listening…", "Te escucho…";
    VoiceNeedsApp => "Voice input works in Midterm.app", "El dictado por voz funciona en Midterm.app";
    VoiceSpeechDenied => "Allow Speech Recognition for Midterm in System Settings", "Permite el reconocimiento de voz a Midterm en Ajustes del Sistema";
    VoiceMicDenied => "Allow the microphone for Midterm in System Settings", "Permite el micrófono a Midterm en Ajustes del Sistema";
    VoiceNoMic => "No microphone found", "No hay ningún micrófono";
    VoiceUnavailable => "Speech recognition isn't available for your language", "El reconocimiento de voz no está disponible para tu idioma";
    VoiceFailed => "Voice input stopped: {}", "El dictado se ha parado: {}";
    // ── Browser ──
    WebTab => "Browser", "Navegador";
    WebAddress => "Enter an address or a port", "Escribe una dirección o un puerto";
    WebCantOpen => "Can't open {}", "No se puede abrir {}";
    WebAgentActive => "Agent active", "Agente activo";
    WebCrashed => "The page keeps crashing", "La página se cierra una y otra vez";
    WebRetry => "Try again", "Reintentar";
    WebNoWebKit => "Couldn't load WebKit", "No se ha podido cargar WebKit";
    McpConnected => "Connected to {}: new sessions can read your panes and use the browser",
        "Conectado a {}: las sesiones nuevas ya ven tus paneles y el navegador";
    WebNoInspector => "This version of WebKit has no inspector", "Esta versión de WebKit no tiene inspector";
    WebZoom => "Page zoom {}%", "Zoom de la página {} %";
    UrlOpenInside => "Open in midterm", "Abrir en midterm";
    UrlOpenOutside => "Open in your browser", "Abrir en tu navegador";
    // ── Agent usage ──
    ActStats => "Agent usage: tokens, models and tasks", "Uso de los agentes: tokens, modelos y tareas";
    StatsTitle => "Agent usage", "Uso de los agentes";
    StatsWeek => "7 days", "7 días";
    StatsMonth => "30 days", "30 días";
    StatsQuarter => "90 days", "90 días";
    StatsAll => "All", "Todo";
    StatsOnly => "Only {}", "Solo {}";
    StatsLoading => "Reading the agents' records…", "Leyendo los registros de los agentes…";
    StatsLoadingCount => "{} of {} files", "{} de {} ficheros";
    StatsEmpty => "No agent activity in this period", "No hay actividad de agentes en este periodo";
    StatsEmptyDetail => "Usage is read from the records Claude Code, Codex, Grok, Copilot and others keep on this computer", "El uso se lee de los registros que guardan en este equipo Claude Code, Codex, Grok, Copilot y otros";
    StatsInput => "Input tokens", "Tokens de entrada";
    StatsOutput => "Output tokens", "Tokens de salida";
    StatsTasks => "Tasks", "Tareas";
    StatsTime => "Agent time", "Tiempo de agente";
    StatsCacheShare => "{}% from cache", "{} % de la caché";
    StatsPerTurn => "{} per turn", "{} por turno";
    StatsTurns => "{} turns", "{} turnos";
    StatsPeak => "up to {} at once", "hasta {} a la vez";
    StatsByDay => "Tokens by day", "Tokens por día";
    StatsByWeek => "Tokens by week", "Tokens por semana";
    StatsInputShort => "input", "entrada";
    StatsOutputShort => "output", "salida";
    StatsWhen => "When they work", "Cuándo trabajan";
    StatsBusiest => "most active {}", "más activo {}";
    StatsLess => "less", "menos";
    StatsMore => "more", "más";
    StatsModels => "Models", "Modelos";
    StatsAgents => "Agents", "Agentes";
    StatsColTasks => "tasks", "tareas";
    StatsColTime => "time", "tiempo";
    StatsColModel => "model", "modelo";
    StatsColWhen => "started", "empezó";
    StatsMoreRows => "{} more", "{} más";
    StatsTopTasks => "Tasks that used the most tokens", "Tareas que más tokens gastan";
    StatsUntitled => "Untitled", "Sin título";
    StatsProjects => "Projects", "Proyectos";
    StatsTools => "Tools", "Herramientas";
    StatsCalls => "{} calls", "{} llamadas";
    StatsToolsFailed => "{} failed", "{} fallaron";
    StatsContext => "Context and code", "Contexto y código";
    StatsCompactions => "context compacted", "veces se compactó el contexto";
    StatsSubagents => "subagents launched", "subagentes lanzados";
    StatsLines => "lines added · removed", "líneas añadidas · quitadas";
    StatsCost => "at API prices, as the agents count it", "a precio de API, según los agentes";
    StatsMedian => "tokens per task (median)", "tokens por tarea (mediana)";
    StatsActiveDays => "{} of {} days with agents", "{} de {} días con agentes";
    StatsFilterHint => "click one to see only its usage", "pulsa uno para ver solo lo suyo";
    StatsHow => "How this is counted", "Cómo se cuenta";
    StatsHowText => "Input counts every token the model reads, including the ones served from the provider's cache; output is what it writes, reasoning included. Agent time joins each task's records with no gap over 10 minutes: two agents working for an hour count two hours. Read from the records of {} on this computer; nothing is sent anywhere.",
        "La entrada cuenta todos los tokens que lee el modelo, también los que sirve la caché del proveedor; la salida es lo que escribe, con el razonamiento. El tiempo de agente junta los registros de cada tarea sin huecos de más de 10 minutos: dos agentes trabajando una hora cuentan dos horas. Leído de los registros de {} en este equipo; no se envía nada.";
    StatsAnd => " and ", " y ";
    StatsWeekdays => "Mon Tue Wed Thu Fri Sat Sun", "lun mar mié jue vie sáb dom";
    StatsWeekdaysLong => "Monday Tuesday Wednesday Thursday Friday Saturday Sunday", "lunes martes miércoles jueves viernes sábado domingo";
    StatsMonths => "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec", "ene feb mar abr may jun jul ago sep oct nov dic";
    StatsDayLetters => "MTWTFSS", "LMXJVSD";
    StatsToday => "today", "hoy";
    // "Nov 19" vs. "19 nov".
    StatsMonthFirst => "1", "0";
    StatsThousands => ",", ".";
    StatsDecimal => ".", ",";
    StatsK => "K", " k";
    StatsMega => "M", " M";
    StatsGiga => "B", " mil M";
    StatsTasksN => "{} tasks", "{} tareas";
    StatsModelsN => "{} models", "{} modelos";
    StatsProjectsN => "{} projects", "{} proyectos";
    StatsHourRange => "{}, {}–{} h", "{}, de {} a {} h";
    StatsOfAgent => "{} of agent time", "{} de agente";
    StatsVsPrev => "{} vs prev. period", "{} vs periodo ant.";
    StatsStreak => "days in a row (best {})", "días seguidos (mejor {})";
    StatsStreak1 => "day in a row (best {})", "día seguido (mejor {})";
    StatsBestStreak => "best streak (days in a row)", "mejor racha (días seguidos)";
    StatsWallParallel => "real time ({}× in parallel)", "tiempo real ({}× en paralelo)";
    StatsWallOnly => "real time with agents", "tiempo real con agentes";
    StatsResponses => "model responses", "respuestas de modelos";
    StatsResponsesN => "{} responses", "{} respuestas";
    StatsBestDay => "busiest day ({})", "día más intenso ({})";
    StatsAvgDay => "{}/day", "{}/día";
    StatsAvgPerResp => "{}/resp.", "{}/resp.";
    StatsShareOfTotal => "{}% of total", "{} % del total";
    StatsFreshCached => "{} new · {} from cache", "{} nuevos · {} de caché";
    StatsAvgTurns => "{} turns/task", "{} turnos/tarea";
    StatsShowLess => "show less", "ver menos";
    StatsClickFilter => "click to filter", "pulsa para filtrar";
    StatsClickClear => "click to show all", "pulsa para ver todos";
    StatsClickOpen => "click to open in new tab", "pulsa para abrir en nueva pestaña";
    StatsToolsFailedRate => "{} failed ({}%)", "{} fallaron ({} %)";
    StatsCallsShare => "{} calls · {}% of all", "{} llamadas · {} % del total";

    // ── macOS menu bar & About panel ──
    MenuAbout => "About Midterm", "Acerca de Midterm";
    MenuPreferences => "Preferences…", "Preferencias…";
    MenuOpenConfig => "Edit config.toml", "Editar config.toml";
    MenuReloadConfig => "Reload Configuration", "Recargar configuración";
    MenuServices => "Services", "Servicios";
    MenuHide => "Hide Midterm", "Ocultar Midterm";
    MenuHideOthers => "Hide Others", "Ocultar otros";
    MenuShowAll => "Show All", "Mostrar todo";
    MenuQuit => "Quit Midterm", "Salir de Midterm";

    MenuFile => "File", "Archivo";
    MenuNewSpace => "New Space", "Nuevo espacio";
    MenuNewSession => "New Agent Session", "Nueva sesión con un agente";
    MenuNewTab => "New Terminal", "Nueva terminal";
    MenuNewWindow => "New Window", "Nueva ventana";
    MenuSplitRight => "Split Right", "Dividir a la derecha";
    MenuSplitDown => "Split Down", "Dividir hacia abajo";
    MenuClosePane => "Close Pane", "Cerrar panel";
    MenuCloseTab => "Close Space", "Cerrar espacio";
    MenuCloseWindow => "Close Window", "Cerrar ventana";

    MenuEdit => "Edit", "Edición";
    MenuUndo => "Undo", "Deshacer";
    MenuRedo => "Redo", "Rehacer";
    MenuCut => "Cut", "Cortar";
    MenuCopy => "Copy", "Copiar";
    MenuPaste => "Paste", "Pegar";
    MenuSelectAll => "Select All", "Seleccionar todo";
    MenuFind => "Find…", "Buscar…";
    MenuFindNext => "Find Next", "Buscar siguiente";
    MenuFindPrev => "Find Previous", "Buscar anterior";
    MenuSearchAgents => "Search Agents…", "Buscar agentes…";
    MenuClear => "Clear Screen and Scrollback", "Limpiar pantalla e historial";

    MenuView => "View", "Visualización";
    MenuPalette => "Command Palette…", "Paleta de comandos…";
    MenuAgents => "Agents Sidebar", "Barra de agentes";
    MenuChanges => "Changes (git diff)", "Cambios (git diff)";
    MenuFiles => "Files", "Ficheros";
    MenuPorts => "Ports Panel", "Panel de puertos";
    MenuProcs => "Processes Panel", "Panel de procesos";
    MenuStats => "Agent Usage", "Uso de los agentes";
    MenuZoomIn => "Bigger Text", "Aumentar texto";
    MenuZoomOut => "Smaller Text", "Reducir texto";
    MenuZoomReset => "Actual Size", "Tamaño original";
    MenuToggleTheme => "Toggle Light/Dark Theme", "Cambiar tema claro/oscuro";
    MenuToggleStream => "Stream Mode", "Modo directo";
    MenuToggleStreamKeys => "Show Keystrokes (Stream Mode)", "Enseñar teclas (modo directo)";
    MenuFullscreen => "Toggle Full Screen", "Pantalla completa";

    MenuShell => "Shell", "Shell";
    MenuJumpAgent => "Go to Agent Needing Attention", "Ir al agente que te necesita";
    MenuQueuePrompt => "Queue Prompt for Agent…", "Encolar prompt para el agente…";
    MenuPrevBlock => "Previous Command Block", "Bloque anterior";
    MenuNextBlock => "Next Command Block", "Bloque siguiente";
    MenuCopyLastOutput => "Copy Last Command Output", "Copiar salida del último comando";
    MenuCopyLastCommand => "Copy Last Command", "Copiar último comando";
    MenuRerunLast => "Rerun Last Command", "Repetir último comando";
    MenuEqualizePanes => "Equalize Pane Sizes", "Igualar tamaño de los paneles";
    MenuMaximizePane => "Maximize Pane", "Ampliar panel";
    MenuFloatPane => "Float Pane", "Hacer flotar el panel";

    MenuWindow => "Window", "Ventana";
    MenuMinimize => "Minimize", "Minimizar";
    MenuZoom => "Zoom", "Zoom";
    MenuNextTab => "Next Space", "Espacio siguiente";
    MenuPrevTab => "Previous Space", "Espacio anterior";
    MenuMoveTabToWindow => "Move Pane to New Window", "Mover panel a ventana nueva";
    MenuNextPane => "Next Pane", "Panel siguiente";
    MenuBringAllToFront => "Bring All to Front", "Traer todo al frente";

    MenuHelp => "Help", "Ayuda";
    MenuManual => "Midterm Manual", "Manual de Midterm";
    MenuReportIssue => "Report an Issue…", "Informar de un problema…";
    MenuGitHub => "Midterm on GitHub", "Midterm en GitHub";

    AboutTagline => "The macOS terminal built for coding with agents.\nNative, fast and lightweight — Rust, Metal & Alacritty.",
        "La terminal para macOS hecha para programar con agentes.\nNativa, rápida y ligera — Rust, Metal y Alacritty.";
    ManualUrl => "https://github.com/midudev/midterm/blob/main/docs/manual.en.md", "https://github.com/midudev/midterm/blob/main/docs/manual.md";
    AboutManual => "Manual", "Manual";
    AboutIssues => "Report an Issue", "Informar de un problema";
    MenuRemote => "Remote Control…", "Control remoto…";
    ActRemote => "Remote control: use midterm from your phone", "Control remoto: usa midterm desde el móvil";
    ActRevokeRemote => "Revoke mobile access and invalidate the QR code", "Revocar acceso móvil e invalidar el QR";
    RemoteTitle => "Remote control", "Control remoto";
    RemotePrivate => "Stream mode hides the QR code and blocks copying the link.",
        "El modo directo oculta el QR y bloquea la copia del enlace.";
    RemoteBody => "Scan with your phone. Keep the code and link private. Anyone with either can control your terminals.",
        "Escanea el código con el móvil. Guarda el código y el enlace en privado. Quien tenga uno de los dos podrá controlar tus terminales.";
    RemoteBodyShort => "Anyone with the QR code or link can control your terminals.",
        "Quien tenga el QR o el enlace podrá controlar tus terminales.";
    RemoteManage => "Revoking access disconnects all phones and invalidates the QR code and link.",
        "Al revocar el acceso se desconectan todos los móviles y dejan de funcionar el QR y el enlace.";
    RemoteFileError => "Check remote.json and its permissions (0600). Previous access may persist after restart.",
        "Revisa remote.json y sus permisos (0600). El acceso anterior podría volver al reiniciar.";
    RemoteStartError => "Could not start remote control. Check the HTTPS relay URL.",
        "No se pudo iniciar el control remoto. Revisa la URL HTTPS del relé.";
    RemoteConnecting => "Connecting to the relay…", "Conectando con el relé…";
    RemoteReady => "Ready · waiting for your phone", "Listo · esperando a tu móvil";
    RemoteIdle => "No connections", "Sin conexiones";
    RemoteOne => "1 connected", "1 conectado";
    RemoteMany => "{} connected", "{} conectados";
    RemoteDevice => "A device", "Un dispositivo";
    RemoteFailed => "Can't reach the relay: {}", "No se llega al relé: {}";
    RemoteRevokedToast => "Remote access was revoked from another copy of Midterm.",
        "El acceso remoto se ha revocado desde otra copia de Midterm.";
    RemoteBusy => "On in another copy of Midterm", "Activo en otra copia de Midterm";
    RemoteReplaced => "In use on another computer", "En uso en otro equipo";
    RemoteReplacedToast => "Another computer is using this remote control. Open it here to take it back.",
        "Otro equipo está usando este control remoto. Ábrelo aquí para recuperarlo.";
    RemoteShow => "Show QR", "Mostrar QR";
    RemoteCopy => "Copy link", "Copiar enlace";
    RemoteCopied => "Link copied: paste it on your phone", "Enlace copiado: pégalo en el móvil";
    RemoteNewCode => "New code", "Código nuevo";
    RemoteOff => "Revoke access", "Revocar acceso";
    RemoteOffShort => "Revoke", "Revocar";
    RemoteOffTip => "Disconnect all phones and invalidate the QR code", "Desconectar todos los móviles y anular el QR";
    RemoteTurnedOff => "Access revoked. The QR code and link are no longer valid.", "Acceso revocado. El QR y el enlace ya no sirven.";
    RemoteRekeyed => "New code: linked phones have to scan it again", "Código nuevo: los móviles vinculados tienen que volver a escanearlo";
    RemoteAwake => "Keep your computer awake while you use remote control.", "Mantén el equipo activo mientras usas el control remoto.";
    RemoteJoined => "Remote control · {} connected", "Control remoto · {} se ha conectado";
    RemoteQueued => "Queued: it goes out when the agent finishes ({} waiting)", "En cola: sale cuando el agente acabe ({} esperando)";
    RemoteQueueFull => "The queue is full", "La cola está llena";
    RemoteClosed => "That session is no longer open", "Esa sesión ya no está abierta";
    RemoteAgentLeft => "Not sent: the agent is no longer running here", "No se ha enviado: el agente ya no está en este panel";

    // ── App updates ──
    MenuCheckUpdates => "Check for Updates…", "Buscar actualizaciones…";
    ActCheckUpdates => "Check for Midterm updates", "Buscar actualizaciones de Midterm";
    FieldCheckUpdates => "Check for updates", "Buscar actualizaciones";
    HelpCheckUpdates => "Checks GitHub on launch and every few hours for a new version of Midterm.",
        "Busca en GitHub al abrir y cada pocas horas si hay una versión nueva de Midterm.";
    UpdateButton => "Update", "Actualizar";
    UpdateButtonDownload => "Download", "Descargar";
    UpdateButtonRetry => "Retry", "Reintentar";
    UpdateButtonRestarting => "Restarting…", "Reiniciando…";
    UpdateHintAuto => "Downloads the new version and restarts Midterm.",
        "Descarga la versión nueva y reinicia Midterm.";
    UpdateHintDownloading => "Downloading Midterm {}…", "Descargando Midterm {}…";
    UpdateVerifying => "Verifying…", "Verificando…";
    UpdateHintManual => "Opens the download in your browser.",
        "Abre la descarga en el navegador.";
    UpdateHintFailed => "Couldn't update: {}", "No se pudo actualizar: {}";
    UpdateMoreChanges => "and {} more changes", "y {} cambios más";
    UpdateAvailableToast => "Midterm {} is available. Click “{}” at the top right.",
        "Midterm {} está disponible. Pulsa «{}» arriba a la derecha.";
    UpdateLatestToast => "You're on the latest version ({}).", "Tienes la última versión ({}).";
    UpdateCheckFailedToast => "Couldn't check for updates: {}", "No se pudo buscar actualizaciones: {}";
    UpdateFailedToast => "Couldn't update Midterm: {}", "No se pudo actualizar Midterm: {}";
    UpdateOpenedDownloadToast => "Opened Midterm {} download in your browser.",
        "Descarga de Midterm {} abierta en el navegador.";
    UpdateBadResponse => "Unexpected response from GitHub", "Respuesta inesperada de GitHub";
    UpdateNoAsset => "This release has no package for your system yet",
        "Esta versión aún no trae paquete para tu sistema";
    UpdateChecksumMismatch => "The download doesn't match its SHA-256 checksum",
        "La descarga no coincide con su suma SHA-256";
    UpdateExtractFailed => "Could not verify or unpack the new version",
        "No se pudo verificar ni descomprimir la versión nueva";
    UpdateWrongVersion => "Downloaded version is {}, expected {}",
        "La versión descargada es {}, no {}";
    UpdateRequiresMacOs => "Midterm {} requires macOS {} or later",
        "Midterm {} necesita macOS {} o posterior";
    UpdateInvalidSignature => "The downloaded app isn't signed by Midterm",
        "La app descargada no está firmada por Midterm";
    UpdateNotNotarized => "Apple hasn't notarized the downloaded app",
        "Apple no ha notarizado la app descargada";
    UpdateScheduleFailed => "Could not schedule the installation",
        "No se pudo programar la instalación";
    UpdateBlockerDev => "Midterm isn't running from an installed package.",
        "Midterm no se está ejecutando desde su app instalada.";
    UpdateBlockerVerifier => "Install GnuPG (gpgv) to verify updates in Midterm.",
        "Instala GnuPG (gpgv) para verificar las actualizaciones desde Midterm.";
    UpdateBlockerTranslocation => "Move Midterm to the Applications folder to update it from the app.",
        "Mueve Midterm a la carpeta Aplicaciones para poder actualizarla desde la app.";
    Translocated => "Move Midterm to the Applications folder and reopen it: until then it can't update itself or connect its tools to your agents.",
        "Mueve Midterm a la carpeta Aplicaciones y vuelve a abrir la app: hasta entonces no podrá actualizarse ni conectar sus herramientas con los agentes.";
    UpdateBlockerPermission => "Your user doesn't have permission to replace Midterm in its folder.",
        "Tu usuario no tiene permiso para cambiar Midterm en su carpeta.";
    UpdateBlockerSystemPkg => "Midterm is managed by your system package manager.",
        "Midterm está instalado desde el gestor de paquetes del sistema.";
    WhatsNewTitle => "You're on Midterm {}", "Ya tienes Midterm {}";
    WhatsNewLeadOne => "Here's what's new.", "Esto es lo que trae.";
    WhatsNewLeadMany => "Here's what changed since {}.", "Esto es lo que ha cambiado desde la {}.";
    WhatsNewInstalled => "Installed", "Instalada";
    WhatsNewEmpty => "Internal improvements, nothing visible.", "Mejoras internas, sin cambios a la vista.";
    WhatsNewNotes => "Notes on GitHub", "Notas en GitHub";
    WhatsNewClose => "Got it", "Entendido";

    // ── New preferences & configuration ──
    FieldPrompt => "Prompt style", "Estilo del prompt";
    HelpPrompt => "Midterm's built-in chips (folder, branch, git status) or your own shell prompt (Starship, p10k…).",
        "Chips propios de Midterm (carpeta, rama, estado de git) o tu propio prompt de la shell (Starship, p10k…).";
    PromptMidterm => "Midterm", "Midterm";
    PromptShell => "Shell (custom)", "Shell (tuyo)";
    FieldShell => "Default shell", "Shell predeterminada";
    HelpShell => "Shell launched in new terminals. System default uses $SHELL (or PowerShell on Windows).",
        "Shell que se abre en terminales nuevos. Predeterminada usa $SHELL (o PowerShell en Windows).";
    ShellDefault => "System default", "Predeterminada";
    FieldStartScreen => "Start screen", "Pantalla de inicio";
    HelpStartScreen => "Show the agent launcher when opening Midterm or a new space. Turn off to open a shell directly.",
        "Muestra el lanzador de agentes al abrir Midterm o un espacio nuevo. Desactívalo para abrir la terminal directa.";
    FieldLigatures => "Font ligatures", "Ligaduras tipográficas";
    HelpLigatures => "Combine operator sequences like ->, =>, != and === when supported by the selected font.",
        "Combina secuencias como ->, =>, != y === cuando la fuente elegida las incluye.";
    FieldBell => "Terminal bell", "Campana del terminal";
    HelpBell => "How Midterm reacts when a program rings the terminal bell (BEL).",
        "Cómo reacciona Midterm cuando un programa hace sonar la campana del terminal (BEL).";
    BellNone => "Off", "Desactivada";
    BellVisual => "Visual flash", "Destello visual";
    BellSound => "System sound", "Sonido del sistema";
    FieldNotificationSound => "Notification sound", "Sonido en avisos";
    HelpNotificationSound => "Play a sound with desktop notifications when an agent finishes or needs you.",
        "Reproduce un sonido en los avisos de escritorio cuando un agente termina o te necesita.";
    FieldConfirmClose => "Confirm before closing", "Confirmar al cerrar";
    HelpConfirmClose => "Ask for confirmation before closing a pane, tab, or window.",
        "Pide confirmación antes de cerrar un panel, pestaña o ventana.";
    ConfirmNever => "Never", "Nunca";
    ConfirmRunning => "When busy", "Si hay procesos";
    ConfirmAlways => "Always", "Siempre";
    FieldConfirmPaste => "Multiline paste warning", "Aviso al pegar varias líneas";
    HelpConfirmPaste => "Ask before pasting multiple lines into a shell or SSH session without bracketed paste.",
        "Pregunta antes de pegar varias líneas en una shell o sesión SSH sin pegado delimitado.";
    FieldQuakeMode => "Dropdown mode (Quake)", "Modo desplegable (Quake)";
    HelpQuakeMode => "Toggle Midterm from anywhere using a global hotkey, sliding from the top of the screen.",
        "Muestra u oculta Midterm desde cualquier app con un atajo global en la parte superior de la pantalla.";
    FieldQuakeHeight => "Dropdown height", "Altura desplegable";
    HelpQuakeHeight => "Fraction of the screen height used in dropdown mode.",
        "Porcentaje de la altura de pantalla usado en modo desplegable.";

    // ── Confirmations & guards ──
    ConfirmCancel => "Cancel", "Cancelar";
    ConfirmPasteTitle => "Paste {} lines?", "¿Pegar {} líneas?";
    ConfirmPasteLine => "Paste and run this line?", "¿Pegar y ejecutar esta línea?";
    ConfirmPasteButton => "Paste", "Pegar";
    ConfirmCloseTitle => "Close active session?", "¿Cerrar sesión activa?";
    ConfirmCloseBody => "A process or agent is still running here.", "Todavía hay un proceso o agente ejecutándose aquí.";
    ConfirmCloseAny => "You can reopen it right away with Undo.", "Puedes recuperarla enseguida con Deshacer.";
    ConfirmCloseButton => "Close", "Cerrar";
    ConfirmQuitTitle => "Quit Midterm?", "¿Salir de Midterm?";
    ConfirmQuitBody => "There are running processes or agents in open panes.", "Hay procesos o agentes ejecutándose en paneles abiertos.";
    ConfirmQuitButton => "Quit", "Salir";

    // ── Context menu, rename, layouts, broadcast & export ──
    CtxCopy => "Copy", "Copiar";
    CtxPaste => "Paste", "Pegar";
    CtxSelectAll => "Select all", "Seleccionar todo";
    CtxSplitRight => "Split right", "Dividir a la derecha";
    CtxSplitDown => "Split down", "Dividir abajo";
    CtxClear => "Clear screen", "Limpiar pantalla";
    CtxOpenFolder => "Open folder in file manager", "Abrir carpeta en el explorador";
    CtxExportOutput => "Export output to file…", "Exportar salida a fichero…";
    CtxRenameSpace => "Rename space…", "Renombrar espacio…";
    CtxDuplicateSpace => "Duplicate space", "Duplicar espacio";
    CtxCloseOtherSpaces => "Close other spaces", "Cerrar otros espacios";
    CtxSaveLayout => "Save space as layout…", "Guardar espacio como plantilla…";
    ActToggleBroadcast => "Toggle broadcast input to all panes", "Activar/desactivar escritura sincronizada";
    ActRenameSpace => "Rename current space", "Renombrar espacio actual";
    ActSaveLayout => "Save current space as layout", "Guardar espacio como plantilla";
    ActExportOutput => "Export pane output to file", "Exportar salida del panel a fichero";
    ActToggleLigatures => "Toggle font ligatures", "Activar/desactivar ligaduras tipográficas";
    BroadcastOnToast => "Broadcast input enabled for this space", "Escritura sincronizada activada en este espacio";
    BroadcastOffToast => "Broadcast input disabled", "Escritura sincronizada desactivada";
    RenameSpacePrompt => "Rename space", "Renombrar espacio";
    RenameSpacePlaceholder => "Space name (leave empty for automatic)", "Nombre del espacio (vacío para automático)";
    SaveLayoutPrompt => "Save workspace layout", "Guardar plantilla de espacio";
    SaveLayoutPlaceholder => "Layout name (e.g. Frontend + API)", "Nombre de la plantilla (ej. Frontend + API)";
    LayoutSavedToast => "Saved layout “{}”", "Plantilla «{}» guardada";
    LayoutHint => "Layout", "Plantilla";
    ExportedToast => "Output saved to {}", "Salida guardada en {}";
    InputConfirm => "OK", "Aceptar";

    // ── Git worktrees & enhanced diff actions ──
    ActNewWorktree => "New git worktree in new space", "Nuevo git worktree en nuevo espacio";
    NewWorktreePrompt => "Create git worktree", "Crear git worktree";
    NewWorktreePlaceholder => "Branch name (e.g. feat/auth)", "Nombre de la rama (ej. feat/auth)";
    WorktreeHint => "Worktree", "Worktree";
    WorktreeCreatedToast => "Opened worktree “{}”", "Worktree «{}» abierto";
    DiffSplitBtn => "Split", "Lado a lado";
    DiffUnifiedBtn => "Unified", "Unificado";
    DiffCommitBtn => "Commit", "Commit";
    DiffPushBtn => "Push", "Push";
    CommitPrompt => "Commit what is staged, or everything", "Commit de lo preparado, o de todo";
    ConfirmPushTitle => "Push “{}”?", "¿Subir «{}»?";
    ConfirmPushBody => "Its commits are published to the remote (git push).", "Sus commits se publican en el remoto (git push).";
    ConfirmStashTitle => "Stash the changes in {}?", "¿Guardar en stash los cambios de {}?";
    ConfirmStashBody => "New files too. Get them back with git stash pop.", "También los ficheros nuevos. Se recuperan con git stash pop.";
    StashButton => "Stash", "Guardar";
    BadBranchName => "That branch name can’t be used", "Ese nombre de rama no vale";
    CommitPlaceholder => "feat: describe your changes", "feat: describe tus cambios";
    CommittedToast => "Committed changes", "Cambios confirmados (commit)";
    PushedToast => "Pushed to remote", "Cambios subidos al remoto";
    StashedToast => "Saved changes to git stash", "Cambios guardados en git stash";
    StagedAllToast => "Staged all changes", "Todos los cambios preparados (stage)";
    UnstagedToast => "Unstaged {}", "Quitado de stage: {}";

    // ── File tree CRUD, project grep, SSH & snippets ──
    CtxOpen => "Open", "Abrir";
    CtxReveal => "Reveal in file manager", "Mostrar en el explorador";
    CtxCopyPath => "Copy path", "Copiar ruta";
    CtxNewFile => "New file…", "Nuevo fichero…";
    CtxNewFolder => "New folder…", "Nueva carpeta…";
    CtxRename => "Rename…", "Renombrar…";
    FileNamePlaceholder => "name.ext", "nombre.ext";
    FolderNamePlaceholder => "folder", "carpeta";
    BadFileName => "That name can’t be used", "Ese nombre no vale";
    NameTaken => "There is already something with that name", "Ya hay algo con ese nombre";
    CtxDelete => "Move to Trash", "Mover a la papelera";
    ActSearchInFiles => "Search text in project files", "Buscar texto en los ficheros del proyecto";
    ProjectSearchPlaceholder => "Search text across project…", "Buscar texto en el proyecto…";
    Searching => "Searching…", "Buscando…";
    ProjectSearchNoResults => "No matches in project", "Sin coincidencias en el proyecto";
    SshHint => "SSH", "SSH";
    SnippetHint => "Snippet", "Snippet";
    ActToggleQuake => "Toggle dropdown window (Quake mode)", "Mostrar/ocultar ventana desplegable (Quake)";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_line_up() {
        assert_eq!(EN.len(), KEYS.len());
        assert_eq!(ES.len(), KEYS.len());
        for (i, k) in KEYS.iter().enumerate() {
            assert_eq!(*k as usize, i);
            let (en, es) = (EN[i], ES[i]);
            assert!(!en.is_empty() && !es.is_empty(), "{k:?}");
            assert_eq!(en.matches("{}").count(), es.matches("{}").count(), "placeholders of {k:?}");
        }
    }

    #[test]
    fn langs() {
        assert_eq!(Lang::from_id("es"), Lang::Es);
        assert_eq!(Lang::from_id("es-ES"), Lang::Es);
        assert_eq!(Lang::from_id("EN"), Lang::En);
        assert_eq!(Lang::from_id("klingon"), Lang::En);
        assert_eq!(Lang::Es.native_name(), "Español");
    }

    #[test]
    fn formats() {
        // English is the default and tests never switch the global language.
        assert_eq!(tf(S::PickerCount, &[&3, &10]), "3 of 10");
        assert_eq!(plural(1, S::Files1, S::FilesN), "1 file");
        assert_eq!(plural(4, S::Files1, S::FilesN), "4 files");
    }
}
