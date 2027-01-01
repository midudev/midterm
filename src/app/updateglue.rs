//! Integración de las actualizaciones de Midterm con la interfaz: búsqueda automática y manual,
//! botón animado en la barra superior con barra de progreso y tooltip con novedades, y tarjeta de
//! «Qué hay de nuevo» al estrenar una versión.

use std::time::{Duration, Instant};

use super::*;
use crate::appupdate::{self, Changes, Event, InstallKind, Release, Staged, Target, Version};
use crate::config::Color;
use crate::font;
use crate::icons::Icon;
use crate::renderer::{L_TOP, L_UI};

/// Primera búsqueda tras abrir la app, para no competir con el arranque.
const FIRST_CHECK: Duration = Duration::from_secs(10);
/// Cada cuánto se vuelve a buscar con la app abierta.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Duración de los 3 latidos al aparecer el botón (como en Midulive).
const PULSE_DURATION: Duration = Duration::from_millis(3600);

fn simulated_version() -> Option<Version> {
    if !cfg!(debug_assertions) {
        return None;
    }
    Version::parse(&std::env::var("MIDTERM_UPDATE_FROM").ok()?)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Phase {
    /// Sin versión nueva o sin buscar todavía.
    Idle,
    /// Hay una versión nueva: el botón la ofrece.
    Available,
    /// Descargando y verificando (0.0 ..= 1.0).
    Downloading(f32),
    /// Instalando al cerrar: la app se está reiniciando.
    Installing,
    /// Falló la descarga o verificación: el botón permite reintentar.
    Failed(String),
}

pub(super) struct UpdateState {
    pub(super) release: Option<Release>,
    pub(super) phase: Phase,
    pub(super) target: Option<Target>,
    pub(super) blocker: Option<S>,
    pub(super) checking: bool,
    pub(super) appeared: Option<Instant>,
    pub(super) next_check: Option<Instant>,
    pub(super) whats_new: Option<WhatsNewCard>,
    /// Pid del ayudante que instala la actualización cuando se cierra la app.
    pub(super) helper: Option<u32>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            release: None,
            phase: Phase::Idle,
            target: None,
            blocker: None,
            checking: false,
            appeared: None,
            next_check: None,
            whats_new: None,
            helper: None,
        }
    }
}

impl UpdateState {
    /// ¿Puede descargarse e instalarse automáticamente desde la app?
    pub(super) fn can_auto_install(&self) -> bool {
        self.blocker.is_none()
            && self.target.is_some()
            && self.release.as_ref().is_some_and(|r| r.package.is_some())
    }

    /// ¿El botón acepta clic en el estado actual?
    pub(super) fn clickable(&self) -> bool {
        match self.phase {
            Phase::Available | Phase::Failed(_) => self.release.is_some(),
            Phase::Idle | Phase::Downloading(_) | Phase::Installing => false,
        }
    }

    /// Texto del botón de la barra superior (`None` si no hay versión nueva).
    pub(super) fn button_label(&self) -> Option<String> {
        let _ = self.release.as_ref()?;
        Some(match &self.phase {
            Phase::Idle => return None,
            Phase::Available => {
                if self.can_auto_install() {
                    i18n::t(S::UpdateButton).into()
                } else {
                    i18n::t(S::UpdateButtonDownload).into()
                }
            },
            Phase::Downloading(f) if *f >= 1.0 => i18n::t(S::UpdateVerifying).into(),
            Phase::Downloading(f) => format!("{} %", (f.clamp(0.0, 1.0) * 100.0).floor() as u32),
            Phase::Installing => i18n::t(S::UpdateButtonRestarting).into(),
            Phase::Failed(_) => {
                if self.can_auto_install() {
                    i18n::t(S::UpdateButtonRetry).into()
                } else {
                    i18n::t(S::UpdateButtonDownload).into()
                }
            },
        })
    }

    fn pulse_active(&self, now: Instant) -> bool {
        if crate::anim::off() || !self.clickable() || matches!(self.phase, Phase::Failed(_)) {
            return false;
        }
        self.appeared.is_some_and(|t| now.saturating_duration_since(t) < PULSE_DURATION)
    }

    fn download_url_for_browser<'a>(&self, release: &'a Release) -> &'a str {
        // En paquetes del sistema de Linux (apt/dnf/pacman) conviene abrir la página de la
        // release con todos los formatos e instrucciones; en el resto, el enlace directo si existe.
        if self.target.as_ref().is_some_and(|t| t.kind == InstallKind::LinuxPackage)
            || self.blocker == Some(S::UpdateBlockerVerifier)
            || release.package.is_none()
        {
            return &release.page;
        }
        release.download_url.as_deref().unwrap_or(&release.page)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CardButton {
    Close,
    Notes,
    Ok,
}

pub(super) struct WhatsNewCard {
    pub(super) from: Version,
    pub(super) changes: Vec<Changes>,
    pub(super) opened: Instant,
    pub(super) panel: Rect,
    pub(super) hits: Vec<(CardButton, Rect)>,
    pub(super) hover: Option<CardButton>,
}

impl WhatsNewCard {
    fn new(from: Version, changes: Vec<Changes>) -> Self {
        Self { from, changes, opened: Instant::now(), panel: Rect::default(), hits: Vec::new(), hover: None }
    }

    fn hit(&self, x: f32, y: f32) -> Option<CardButton> {
        self.hits.iter().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }
}

impl App {
    /// Arranca el sistema de actualizaciones: limpia restos, avisa si falló la instalación
    /// anterior, comprueba si acabamos de subir de versión y programa la búsqueda periódica.
    pub(super) fn start_app_updates(&mut self) {
        if cfg!(feature = "bench") {
            return;
        }
        let target = appupdate::running_target();
        let blocker = appupdate::install_blocker(target.as_ref());
        self.update.target = target.clone();
        self.update.blocker = blocker;

        if let Some(err) = appupdate::take_failure() {
            self.toast(i18n::tf(S::UpdateFailedToast, &[&err]));
        }
        if let Some(target) = target.clone() {
            let _ = std::thread::Builder::new()
                .name("update-clean".into())
                .stack_size(128 * 1024)
                .spawn(move || appupdate::clean_leftovers(&target));
        }

        // Novedades si acabamos de estrenar versión.
        if let Some(from) = appupdate::check_upgraded_from().filter(|_| self.cfg.check_updates && target.is_some()) {
            let proxy = self.proxy.clone();
            let to = Version::current();
            let _ = std::thread::Builder::new().name("whats-new".into()).stack_size(512 * 1024).spawn(move || {
                match appupdate::changes_between(&from, &to) {
                    Ok(changes) if !changes.is_empty() => {
                        let _ = proxy.send_event(UserEvent::AppUpdate(Event::WhatsNew { from, changes }));
                    },
                    Err(_) => {
                        // Sin red: reintentar la próxima vez que se abra.
                        appupdate::restore_last_version(&from);
                    },
                    Ok(_) => {},
                }
            });
        }

        // Búsqueda automática: solo en la app instalada, o si se ensaya con MIDTERM_UPDATE_FROM.
        let forced = simulated_version().is_some();
        if self.cfg.check_updates && (target.is_some() || forced) {
            let delay = if forced { Duration::from_secs(1) } else { FIRST_CHECK };
            self.update.next_check = Some(Instant::now() + delay);
        }
    }

    pub(super) fn update_auto_enabled(&mut self) {
        if self.cfg.check_updates
            && self.update.release.is_none()
            && self.update.target.is_some()
            && self.update.next_check.is_none()
        {
            self.check_app_updates(false);
        }
    }

    /// Busca una versión nueva en GitHub. Con `manual`, avisa también si ya estás al día o si
    /// falló la consulta.
    pub(super) fn check_app_updates(&mut self, manual: bool) {
        if self.update.checking || matches!(self.update.phase, Phase::Downloading(_) | Phase::Installing) {
            return;
        }
        self.update.checking = true;
        // `MIDTERM_UPDATE_FROM=0.1.0` simula esa versión para ensayar actualizaciones.
        let current = simulated_version().unwrap_or_else(Version::current);
        let kind = self.update.target.as_ref().map(|t| t.kind);
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("update-check".into()).stack_size(512 * 1024).spawn(move || {
            let result = appupdate::check(&current, kind);
            let _ = proxy.send_event(UserEvent::AppUpdate(Event::Checked { manual, result }));
        });
        if let Err(e) = spawned {
            self.app_update_event(Event::Checked { manual, result: Err(e.to_string()) });
        }
    }

    pub(super) fn app_update_event(&mut self, ev: Event) {
        match ev {
            Event::Checked { manual, result } => {
                self.update.checking = false;
                if !manual && !self.cfg.check_updates {
                    return;
                }
                if self.cfg.check_updates && self.update.target.is_some() {
                    self.update.next_check = Some(Instant::now() + CHECK_EVERY);
                }
                match result {
                    Ok(Some(release)) => {
                        let is_new = self.update.release.as_ref() != Some(&release);
                        if is_new && matches!(self.update.phase, Phase::Idle | Phase::Available | Phase::Failed(_)) {
                            self.update.release = Some(release);
                            self.update.phase = Phase::Available;
                            self.update.appeared = Some(Instant::now());
                            self.relayout();
                            self.redraw_all();
                        }
                        if manual || is_new {
                            let version =
                                self.update.release.as_ref().map(|r| r.version.to_string()).unwrap_or_default();
                            let btn = self.update.button_label().unwrap_or_else(|| i18n::t(S::UpdateButton).into());
                            self.toast(i18n::tf(S::UpdateAvailableToast, &[&version, &btn]));
                        }
                    },
                    Ok(None) => {
                        if self.update.clickable() {
                            self.update.release = None;
                            self.update.phase = Phase::Idle;
                            self.update.appeared = None;
                            self.relayout();
                            self.redraw_all();
                        }
                        if manual {
                            self.toast(i18n::tf(S::UpdateLatestToast, &[&Version::current()]));
                        }
                    },
                    Err(err) => {
                        if manual {
                            self.toast(i18n::tf(S::UpdateCheckFailedToast, &[&err]));
                        }
                    },
                }
            },
            Event::Progress(fraction) => {
                if matches!(self.update.phase, Phase::Downloading(_)) {
                    self.update.phase = Phase::Downloading(fraction);
                    if fraction >= 1.0 {
                        self.relayout();
                    }
                    self.redraw_all();
                }
            },
            Event::Prepared(Ok(staged)) => self.install_app_update(staged),
            Event::Prepared(Err(err)) => self.fail_app_update(err),
            Event::WhatsNew { from, changes } => {
                if self.cfg.check_updates && !changes.is_empty() {
                    self.update.whats_new = Some(WhatsNewCard::new(from, changes));
                    self.redraw_all();
                }
            },
        }
    }

    /// Clic en el botón de la barra superior: descarga e instala (si puede) o abre la descarga en
    /// el navegador para bajarla en un clic.
    pub(super) fn activate_app_update(&mut self) {
        let Some(release) = self.update.release.clone() else { return };
        if !self.update.can_auto_install() {
            let url = self.update.download_url_for_browser(&release).to_string();
            platform::open(&url);
            self.toast(i18n::tf(S::UpdateOpenedDownloadToast, &[&release.version]));
            return;
        }
        match self.update.phase {
            Phase::Available | Phase::Failed(_) => self.start_update_download(release),
            Phase::Idle | Phase::Downloading(_) | Phase::Installing => {},
        }
    }

    fn start_update_download(&mut self, release: Release) {
        let Some(target) = self.update.target.clone() else { return };
        self.update.phase = Phase::Downloading(0.0);
        self.relayout();
        self.redraw_all();
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("update-download".into()).stack_size(1024 * 1024).spawn(move || {
            let mut last_pct = None;
            let result = appupdate::prepare(&release, &target, &mut |got, total| {
                let Some(total) = total.filter(|&t| t > 0) else { return };
                let pct = got.saturating_mul(100) / total;
                if last_pct != Some(pct) {
                    last_pct = Some(pct);
                    let _ = proxy.send_event(UserEvent::AppUpdate(Event::Progress(got as f32 / total as f32)));
                }
            });
            let _ = proxy.send_event(UserEvent::AppUpdate(Event::Prepared(result)));
        });
        if let Err(e) = spawned {
            self.fail_app_update(e.to_string());
        }
    }

    fn install_app_update(&mut self, staged: Staged) {
        let Some(target) = self.update.target.clone() else { return };
        if let Err(message) = self.diff_save_on_exit() {
            self.fail_app_update(message);
            return;
        }
        match appupdate::install_when_closed(staged, &target) {
            Ok(pid) => self.update.helper = Some(pid),
            Err(err) => {
                self.fail_app_update(err);
                return;
            },
        }
        self.update.phase = Phase::Installing;
        self.relayout();
        self.redraw_all();
        // Cierre limpio: `App::exiting` guarda la sesión y el ayudante instala y reabre Midterm.
        self.exit = true;
    }

    fn fail_app_update(&mut self, err: String) {
        self.update.phase = Phase::Failed(err.clone());
        self.relayout();
        self.redraw_all();
        self.toast(i18n::tf(S::UpdateFailedToast, &[&err]));
    }

    /// Temporizadores de las actualizaciones: próxima consulta periódica y latido inicial del botón.
    pub(super) fn update_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut wake = None;
        if let Some(due) = self.update.next_check {
            if now >= due {
                self.update.next_check = if self.cfg.check_updates && self.update.target.is_some() {
                    Some(now + CHECK_EVERY)
                } else {
                    None
                };
                if self.cfg.check_updates {
                    self.check_app_updates(false);
                }
            } else {
                wake = Some(due);
            }
        }
        if self.update.pulse_active(now) {
            self.animate_after(crate::anim::FRAME);
        }
        wake
    }

    // ───────────────────────── Tarjeta «Qué hay de nuevo» ─────────────────────────

    pub(super) fn whats_new_key(&mut self, ev: &KeyEvent) {
        if matches!(&ev.logical_key, Key::Named(NamedKey::Escape | NamedKey::Enter)) {
            self.update.whats_new = None;
            self.redraw_all();
        }
    }

    pub(super) fn whats_new_click(&mut self, x: f32, y: f32) {
        let Some(card) = &self.update.whats_new else { return };
        match card.hit(x, y) {
            Some(CardButton::Close | CardButton::Ok) => {
                self.update.whats_new = None;
                self.redraw_all();
            },
            Some(CardButton::Notes) => {
                if let Some(page) = card.changes.first().map(|c| c.page.clone()) {
                    platform::open(&page);
                }
            },
            None if !card.panel.contains(x, y) => {
                self.update.whats_new = None;
                self.redraw_all();
            },
            None => {},
        }
    }

    pub(super) fn whats_new_hover(&mut self, x: f32, y: f32) {
        let Some(card) = self.update.whats_new.as_mut() else { return };
        let h = card.hit(x, y);
        if h != card.hover {
            card.hover = h;
            self.redraw();
        }
        self.set_cursor_icon(if h.is_some() { CursorIcon::Pointer } else { CursorIcon::Default });
    }

    #[cfg(feature = "bench")]
    pub(super) fn bench_appupdate(&mut self, mode: &str) {
        use crate::appupdate::Package;
        let release = Release {
            version: Version::parse("0.3.0").unwrap(),
            notes: "## New\n\n- Built-in auto-updater for macOS, Windows and Linux\n- Faster tab animations and lower memory footprint\n\n## Fixes\n\n- Fix scrollback rendering on high-DPI displays\n".into(),
            page: "https://github.com/midudev/midterm/releases/tag/v0.3.0".into(),
            download_url: Some("https://github.com/midudev/midterm/releases/download/v0.3.0/Midterm-0.3.0-macos-arm64.zip".into()),
            package: Some(Package {
                filename: "Midterm-0.3.0-macos-arm64.zip".into(),
                url: "https://github.com/midudev/midterm/releases/download/v0.3.0/Midterm-0.3.0-macos-arm64.zip".into(),
                checksum_url: "https://github.com/midudev/midterm/releases/download/v0.3.0/Midterm-0.3.0-macos-arm64.zip.sha256".into(),
                single_checksum: true,
            }),
        };
        match mode {
            "download" => {
                self.update.target = Some(Target { kind: InstallKind::LinuxPackage, path: PathBuf::from("/usr/bin/midterm") });
                self.update.blocker = Some(S::UpdateBlockerSystemPkg);
                self.update.release = Some(release);
                self.update.phase = Phase::Available;
                self.update.appeared = None;
                self.update.whats_new = None;
            },
            "downloading" => {
                self.update.target = Some(Target { kind: InstallKind::MacApp, path: PathBuf::from("/Applications/Midterm.app") });
                self.update.blocker = None;
                self.update.release = Some(release);
                self.update.phase = Phase::Downloading(0.64);
                self.update.appeared = None;
                self.update.whats_new = None;
            },
            "whatsnew" => {
                self.update.release = None;
                self.update.phase = Phase::Idle;
                self.update.whats_new = Some(WhatsNewCard::new(
                    Version::parse("0.2.0").unwrap(),
                    vec![Changes {
                        version: Version::parse("0.3.0").unwrap(),
                        page: "https://github.com/midudev/midterm/releases/tag/v0.3.0".into(),
                        date: Some("2027-01-01".into()),
                        sections: appupdate::note_sections(&release.notes),
                    }],
                ));
                if let Some(c) = self.update.whats_new.as_mut() {
                    c.opened = Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now);
                }
            },
            _ => {
                self.update.target = Some(Target { kind: InstallKind::MacApp, path: PathBuf::from("/Applications/Midterm.app") });
                self.update.blocker = None;
                self.update.release = Some(release);
                self.update.phase = Phase::Available;
                self.update.appeared = None;
                self.update.whats_new = None;
            },
        }
        self.relayout();
        self.redraw_all();
    }
}

// ───────────────────────── Dibujo del botón y tooltip ─────────────────────────

/// Botón píldora animado en la barra superior (como en Midulive): icono de descarga, etiqueta,
/// relleno de progreso al descargar y 3 latidos suaves al aparecer.
pub(super) fn draw_bar_button(ctx: &mut Ctx, r: Rect, update: &UpdateState, over: f32, now: Instant) {
    if r.w <= 0.0 {
        return;
    }
    let Some(label) = update.button_label() else { return };
    let theme = ctx.theme;
    let s = ctx.scale;
    let failed = matches!(update.phase, Phase::Failed(_));
    let color = if failed { theme.ansi[3] } else { theme.accent };
    let enabled = update.clickable();
    let radius = (r.h / 2.0).round();
    let line = s.round().max(1.0);

    // Latido de entrada (3 pulsos en 3,6 s, como en Midulive).
    let (appear, glow) = if update.pulse_active(now) {
        let t = now.saturating_duration_since(update.appeared.unwrap_or(now)).as_secs_f32()
            / PULSE_DURATION.as_secs_f32();
        let appear = (t * 8.0).min(1.0);
        let glow = (t * 3.0 * std::f32::consts::PI).sin().powi(2) * (1.0 - t);
        (appear, glow)
    } else {
        (1.0, 0.0)
    };
    let dim = if !enabled && !matches!(update.phase, Phase::Downloading(_)) { 0.65 } else { 1.0 };
    let alpha = appear * dim;

    if glow > 0.01 {
        let spread = (4.0 * s * glow).round().max(1.0);
        let halo = Rect::new(r.x - spread, r.y - spread, r.w + 2.0 * spread, r.h + 2.0 * spread);
        ctx.rounded(L_UI, halo, radius + spread, color.alpha(0.28 * glow));
    }

    // Borde + relleno suave.
    ctx.rounded(L_UI, r, radius, color.alpha(0.45 * alpha));
    let inner = Rect::new(r.x + line, r.y + line, (r.w - 2.0 * line).max(0.0), (r.h - 2.0 * line).max(0.0));
    let inner_r = (radius - line).max(0.0);
    let fill_a = if enabled { 0.16 + 0.10 * over } else { 0.14 };
    ctx.rounded(L_UI, inner, inner_r, theme.chrome.mix(color, fill_a).alpha(alpha));

    // Progreso de descarga rellenando el botón de izquierda a derecha.
    if let Phase::Downloading(frac) = update.phase {
        let frac = frac.clamp(0.0, 1.0);
        let pw = (inner.w * frac).round();
        if pw > 1.0 {
            let clip_before = ctx.frame.intersect_clip([inner.x, inner.y, pw, inner.h]);
            ctx.rounded(L_UI, inner, inner_r, color.alpha(0.30));
            ctx.frame.set_clip(clip_before);
        }
    }

    let style = font::UI | font::SMALL | font::BOLD;
    let icon_px = (r.h * 0.48).round();
    let pad_x = (9.0 * s).round();
    let icon_gap = (5.0 * s).round();
    let icon = if failed { Icon::Reload } else { Icon::ArrowDown };
    let ix = (r.x + pad_x).round();
    let iy = (r.y + (r.h - icon_px) / 2.0).round();
    if let Some(g) = ctx.renderer.icon(icon, icon_px as u32) {
        ctx.frame.glyph(L_UI, &g, ix, iy, color.alpha(alpha));
    }
    let ty = (r.y + (r.h - ctx.fonts.cell(style).h) / 2.0).round();
    ctx.text(L_UI, (ix + icon_px + icon_gap).round(), ty, &label, color.alpha(alpha), style);
}

/// Tooltip multilínea bajo el botón: versión, primeras novedades y qué pasará al pulsarlo.
pub(super) fn draw_tooltip(ctx: &mut Ctx, anchor: Rect, update: &UpdateState, win_w: f32) {
    let Some(release) = update.release.as_ref() else { return };
    let theme = ctx.theme;
    let s = ctx.scale;
    const TITLE: u8 = font::UI | font::SMALL | font::BOLD;
    const BODY: u8 = font::UI | font::SMALL;
    let title = format!("Midterm {}", release.version);
    let items = appupdate::highlights(&release.notes);
    let hint = match &update.phase {
        Phase::Downloading(f) if *f >= 1.0 => i18n::t(S::UpdateVerifying).into(),
        Phase::Downloading(_) => i18n::tf(S::UpdateHintDownloading, &[&release.version]),
        Phase::Installing => i18n::t(S::UpdateButtonRestarting).into(),
        Phase::Failed(err) if update.can_auto_install() => i18n::tf(S::UpdateHintFailed, &[err]),
        _ if update.can_auto_install() => i18n::t(S::UpdateHintAuto).into(),
        _ => match update.blocker {
            Some(b) => format!("{} {}", i18n::t(b), i18n::t(S::UpdateHintManual)),
            None => i18n::t(S::UpdateHintManual).into(),
        },
    };

    let pad_x = (11.0 * s).round();
    let pad_y = (8.0 * s).round();
    let max_w = (320.0 * s).min(win_w - 16.0 * s).max(160.0 * s);
    let inner_max = (max_w - 2.0 * pad_x).max(80.0 * s);

    let mut lines: Vec<(String, u8, bool)> = Vec::new();
    lines.push((title, TITLE, false));
    for item in items {
        for wrapped in wrap(ctx, &item, inner_max, BODY) {
            lines.push((wrapped, BODY, false));
        }
    }
    let hint_lines = wrap(ctx, &hint, inner_max, BODY);
    let has_gap = !lines.is_empty() && !hint_lines.is_empty();
    let content_w = lines
        .iter()
        .map(|(l, st, _)| ctx.text_width_in(l, *st))
        .chain(hint_lines.iter().map(|l| ctx.text_width_in(l, BODY)))
        .fold(0.0_f32, f32::max);
    let w = (content_w + 2.0 * pad_x).ceil().min(max_w);
    let lh = (ctx.fonts.cell(BODY).h * 1.32).round();
    let gap_h = if has_gap { (5.0 * s).round() } else { 0.0 };
    let h = (2.0 * pad_y + (lines.len() + hint_lines.len()) as f32 * lh + gap_h).round();
    let x = (anchor.x + anchor.w / 2.0 - w / 2.0).min(win_w - w - 6.0 * s).max(6.0 * s).round();
    let y = (anchor.y + anchor.h + 6.0 * s).round();

    let bg = if theme.dark { Color::hex("#1f1f1f").unwrap() } else { Color::hex("#171717").unwrap() };
    let fg = if theme.dark { theme.fg } else { Color::hex("#ffffff").unwrap() };
    ctx.rounded(L_TOP, Rect::new(x, y, w, h), (6.0 * s).round(), bg);

    let mut cy = y + pad_y;
    for (line, style, _) in &lines {
        ctx.text(L_TOP, x + pad_x, cy, line, fg, *style);
        cy += lh;
    }
    if has_gap {
        cy += gap_h;
    }
    for line in &hint_lines {
        ctx.text(L_TOP, x + pad_x, cy, line, fg.alpha(0.72), BODY);
        cy += lh;
    }
}

// ───────────────────────── Dibujo de «Qué hay de nuevo» ─────────────────────────

pub(super) fn draw_whats_new(ctx: &mut Ctx, card: &mut WhatsNewCard, win: (f32, f32), top: f32, now: Instant) {
    let Some(newest) = card.changes.first() else { return };
    let theme = ctx.theme;
    let s = ctx.scale;
    let k = crate::anim::opening(card.opened, now);
    let drop = ((1.0 - k) * crate::anim::OPEN_DROP_PT * s).round();
    let mark = ctx.frame.mark();
    const UI: u8 = font::UI;
    const BOLD: u8 = font::UI | font::BOLD;
    const SMALL: u8 = font::UI | font::SMALL;
    let ui_h = ctx.fonts.cell(UI).h;
    let small_h = ctx.fonts.cell(SMALL).h;
    let pad = (22.0 * s).round();
    let w = (480.0 * s).min(win.0 - 32.0 * s).max(280.0 * s).round();
    let inner = w - 2.0 * pad;
    let line_h = (ui_h * 1.38).round();
    let small_lh = (small_h * 1.38).round();
    let btn_h = (32.0 * s).round();

    let title = i18n::tf(S::WhatsNewTitle, &[&newest.version]);
    let lead = if card.changes.len() > 1 {
        i18n::tf(S::WhatsNewLeadMany, &[&card.from])
    } else {
        i18n::t(S::WhatsNewLeadOne).into()
    };

    // Preparamos las líneas visibles de las versiones (limitado al alto de la ventana).
    let max_body_h = (win.1 - top - 2.0 * pad - btn_h - 120.0 * s).max(120.0 * s);
    struct Row {
        version: String,
        installed: bool,
        date: Option<String>,
        items: Vec<Vec<String>>,
    }
    let mut rows = Vec::new();
    let mut body_h = 0.0_f32;
    let text_w = (inner - 24.0 * s).max(100.0 * s);
    for (idx, change) in card.changes.iter().enumerate() {
        let mut items = Vec::new();
        for (_, list) in &change.sections {
            for item in list {
                let text = format!("• {}", appupdate::capitalize(item));
                items.push(wrap(ctx, &text, text_w, SMALL));
            }
        }
        if items.is_empty() {
            items.push(wrap(ctx, i18n::t(S::WhatsNewEmpty), text_w, SMALL));
        }
        let item_lines: usize = items.iter().map(Vec::len).sum();
        let row_h = line_h + item_lines as f32 * small_lh + (10.0 * s).round();
        if idx > 0 && body_h + row_h > max_body_h {
            break;
        }
        body_h += row_h;
        rows.push(Row {
            version: change.version.to_string(),
            installed: idx == 0,
            date: change.date.clone(),
            items,
        });
    }

    let head_h = line_h + small_lh + (14.0 * s).round();
    let h = (2.0 * pad + head_h + body_h + (12.0 * s).round() + btn_h).round();
    let x = ((win.0 - w) / 2.0).round();
    let y = (top + ((win.1 - top - h) / 2.0).max(16.0 * s) * 0.6 - drop).round();
    let panel = Rect::new(x, y, w, h);
    card.panel = panel;
    card.hits.clear();

    ctx.frame.rect(L_TOP, 0.0, 0.0, win.0, win.1, Color([0.0, 0.0, 0.0, if theme.dark { 0.45 } else { 0.18 }]));
    let radius = (12.0 * s).round();
    ctx.rounded(L_TOP, Rect::new(x - s, y - s, w + 2.0 * s, h + 2.0 * s), radius + s, theme.border);
    let card_bg = if theme.dark { theme.bg.mix(theme.fg, 0.04) } else { theme.bg };
    ctx.rounded(L_TOP, panel, radius, card_bg);

    // Cabecera y tecla Esc.
    let mut cy = y + pad;
    ctx.text(L_TOP, x + pad, cy, &title, theme.fg, BOLD);
    let close_w = ctx.keys_width_in("esc", SMALL);
    let key_fg = if card.hover == Some(CardButton::Close) { theme.fg } else { theme.muted };
    ctx.keys_in(L_TOP, "esc", x + w - pad, cy + ui_h / 2.0, card_bg, key_fg, SMALL);
    card.hits.push((
        CardButton::Close,
        Rect::new(x + w - pad - close_w - 6.0 * s, cy - 6.0 * s, close_w + 12.0 * s, ui_h + 12.0 * s),
    ));
    cy += line_h;
    ctx.text(L_TOP, x + pad, cy, &lead, theme.muted, SMALL);
    cy += small_lh + (14.0 * s).round();

    // Línea de tiempo de versiones.
    let dot_d = (8.0 * s).round();
    let tx = x + pad + (18.0 * s).round();
    for row in &rows {
        let dot_y = (cy + (ui_h - dot_d) / 2.0).round();
        let dot_color = if row.installed { theme.accent } else { theme.muted.alpha(0.6) };
        ctx.rounded(L_TOP, Rect::new(x + pad, dot_y, dot_d, dot_d), dot_d / 2.0, dot_color);
        ctx.text(L_TOP, tx, cy, &row.version, theme.fg, BOLD);
        let mut vx = tx + ctx.text_width_in(&row.version, BOLD) + (8.0 * s).round();
        if row.installed {
            let badge = i18n::t(S::WhatsNewInstalled);
            let bw = ctx.text_width_in(badge, SMALL) + (10.0 * s).round();
            let bh = (small_h + 4.0 * s).round();
            let by = (cy + (ui_h - bh) / 2.0).round();
            ctx.rounded(L_TOP, Rect::new(vx, by, bw, bh), (4.0 * s).round(), theme.accent.alpha(0.16));
            ctx.text(L_TOP, vx + (5.0 * s).round(), by + (2.0 * s).round(), badge, theme.accent, SMALL);
            vx += bw + (8.0 * s).round();
        }
        if let Some(date) = &row.date {
            ctx.text(L_TOP, vx, cy + ((ui_h - small_h) / 2.0).round(), date, theme.muted, SMALL);
        }
        cy += line_h;
        for wrapped in &row.items {
            for line in wrapped {
                ctx.text(L_TOP, tx, cy, line, theme.fg.alpha(0.88), SMALL);
                cy += small_lh;
            }
        }
        cy += (10.0 * s).round();
    }

    // Botones inferiores.
    let by = y + h - pad - btn_h;
    let notes_label = i18n::t(S::WhatsNewNotes);
    let ok_label = i18n::t(S::WhatsNewClose);
    let notes_w = (ctx.text_width_in(notes_label, SMALL) + 22.0 * s).round();
    let ok_w = (ctx.text_width_in(ok_label, UI) + 32.0 * s).round();
    let notes_r = Rect::new(x + pad, by, notes_w, btn_h);
    let ok_r = Rect::new(x + w - pad - ok_w, by, ok_w, btn_h);

    let notes_bg = theme.fg.alpha(if card.hover == Some(CardButton::Notes) { 0.13 } else { 0.06 });
    ctx.rounded(L_TOP, notes_r, (8.0 * s).round(), notes_bg);
    ctx.text(
        L_TOP,
        (notes_r.x + (notes_w - ctx.text_width_in(notes_label, SMALL)) / 2.0).round(),
        (by + (btn_h - small_h) / 2.0).round(),
        notes_label,
        theme.fg,
        SMALL,
    );
    card.hits.push((CardButton::Notes, notes_r));

    let ok_bg = if card.hover == Some(CardButton::Ok) { theme.accent.mix(theme.fg, 0.12) } else { theme.accent };
    let ok_fg = if theme.dark { theme.bg } else { Color([1.0; 4]) };
    ctx.rounded(L_TOP, ok_r, (8.0 * s).round(), ok_bg);
    ctx.text(
        L_TOP,
        (ok_r.x + (ok_w - ctx.text_width_in(ok_label, UI)) / 2.0).round(),
        (by + (btn_h - ui_h) / 2.0).round(),
        ok_label,
        ok_fg,
        UI,
    );
    card.hits.push((CardButton::Ok, ok_r));

    if k < 1.0 {
        ctx.frame.fade_since(mark, k);
    }
}

fn wrap(ctx: &Ctx, text: &str, max: f32, style: u8) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if !line.is_empty() && ctx.text_width_in(&candidate, style) > max {
            out.push(std::mem::take(&mut line));
            line = word.to_string();
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appupdate::Package;

    fn sample_release(with_pkg: bool) -> Release {
        Release {
            version: Version::parse("0.3.0").unwrap(),
            notes: "## New\n\n- auto update\n".into(),
            page: "https://github.com/midudev/midterm/releases/tag/v0.3.0".into(),
            download_url: Some("https://example.com/Midterm-0.3.0.zip".into()),
            package: with_pkg.then(|| Package {
                filename: "Midterm-0.3.0.zip".into(),
                url: "https://example.com/Midterm-0.3.0.zip".into(),
                checksum_url: "https://example.com/Midterm-0.3.0.zip.sha256".into(),
                single_checksum: true,
            }),
        }
    }

    #[test]
    fn button_labels_and_browser_fallback_match_install_kind() {
        let mut st = UpdateState::default();
        assert_eq!(st.button_label(), None);
        assert!(!st.clickable());

        // Instalación actualizable (macOS app, Windows MSI/exe, Linux AppImage/tarball).
        st.target = Some(Target { kind: InstallKind::MacApp, path: PathBuf::from("/Applications/Midterm.app") });
        st.blocker = None;
        st.release = Some(sample_release(true));
        st.phase = Phase::Available;
        assert!(st.can_auto_install());
        assert!(st.clickable());
        assert_eq!(st.button_label().as_deref(), Some(i18n::t(S::UpdateButton)));

        st.phase = Phase::Downloading(0.42);
        assert!(!st.clickable());
        assert_eq!(st.button_label().as_deref(), Some("42 %"));
        st.phase = Phase::Downloading(1.0);
        assert_eq!(st.button_label().as_deref(), Some(i18n::t(S::UpdateVerifying)));

        st.phase = Phase::Installing;
        assert!(!st.clickable());
        assert_eq!(st.button_label().as_deref(), Some(i18n::t(S::UpdateButtonRestarting)));

        st.phase = Phase::Failed("network".into());
        assert!(st.clickable());
        assert_eq!(st.button_label().as_deref(), Some(i18n::t(S::UpdateButtonRetry)));

        // Paquete del sistema en Linux: ofrece botón «Download» y abre la página de la release.
        st.target = Some(Target { kind: InstallKind::LinuxPackage, path: PathBuf::from("/usr/bin/midterm") });
        st.blocker = Some(S::UpdateBlockerSystemPkg);
        st.phase = Phase::Available;
        assert!(!st.can_auto_install());
        assert!(st.clickable());
        assert_eq!(st.button_label().as_deref(), Some(i18n::t(S::UpdateButtonDownload)));
        let rel = st.release.as_ref().unwrap();
        assert_eq!(st.download_url_for_browser(rel), rel.page);

        // Carpeta sin permisos en macOS/Windows: ofrece «Download» con enlace directo al paquete.
        st.target = Some(Target { kind: InstallKind::WindowsMsi, path: PathBuf::from("C:\\Midterm\\midterm.exe") });
        st.blocker = Some(S::UpdateBlockerPermission);
        assert_eq!(st.download_url_for_browser(rel), "https://example.com/Midterm-0.3.0.zip");
        st.blocker = Some(S::UpdateBlockerVerifier);
        assert_eq!(st.download_url_for_browser(rel), rel.page);
    }
}
