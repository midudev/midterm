use super::*;
use crate::agentstatus::agent_name;
use crate::i18n::tf;
use crate::usage::{Credits, CreditsState, Pace, Period, Quota, Sample};

const SMALL: u8 = font::UI | font::SMALL;
/// Alto de la gráfica de consumo de la tarjeta, en líneas de la interfaz.
const CHART: f32 = 3.4;
const DAY: u64 = 24 * 60 * 60;

fn tint(theme: &crate::config::Theme, quota: Option<Quota>) -> Color {
    level(theme, quota.map(|w| w.left))
}

/// El color de lo que queda, en porcentaje: rojo hasta el 10 %, amarillo hasta el 25 %.
fn level(theme: &crate::config::Theme, left: Option<u8>) -> Color {
    match left {
        None => theme.muted,
        Some(0..=10) => theme.error,
        Some(11..=25) => theme.ansi[3],
        Some(_) => theme.success,
    }
}

/// Diferencia con UTC y día de la semana (0, el domingo) del instante `t` en hora local.
fn local_day(t: u64) -> (i64, usize) {
    let Some(t) = crate::restore::local_date(t) else { return (0, 0) };
    (i64::from(t.offset().seconds()), t.weekday().to_sunday_zero_offset() as usize)
}

/// Las medianoches (hora local) entre `from` y `to`, con el día de la semana que empieza en
/// cada una.
fn midnights(from: u64, to: u64) -> Vec<(u64, usize)> {
    let mut out = Vec::new();
    let mut t = from;
    while out.len() < 40 {
        let offset = local_day(t).0;
        let next = t as i64 + DAY as i64 - (t as i64 + offset).rem_euclid(DAY as i64);
        // Si entre medias cambia la hora (verano, invierno), la medianoche se mueve con ella.
        let next = (next + offset - local_day(next as u64).0) as u64;
        if next <= t || next >= to {
            break;
        }
        out.push((next, local_day(next).1));
        t = next;
    }
    out
}

/// Cada columna de píxeles que cruza la polilínea `points` (de x creciente): su x y lo más
/// alto y lo más bajo por donde pasa en ella.
fn columns(points: &[(f32, f32)]) -> Vec<(f32, f32, f32)> {
    let Some(first) = points.first() else { return Vec::new() };
    let x0 = first.0.floor();
    let mut out = Vec::new();
    for w in points.windows(2) {
        let ((ax, ay), (bx, by)) = (w[0], w[1]);
        let at = |x: f32| if bx > ax { ay + (by - ay) * ((x - ax) / (bx - ax)).clamp(0.0, 1.0) } else { by };
        let mut c = ax.floor();
        while c <= bx {
            let (y0, y1) = (at(c.max(ax)), at((c + 1.0).min(bx)));
            let i = (c - x0).max(0.0) as usize;
            if out.len() <= i {
                out.resize(i + 1, (0.0, f32::MAX, f32::MIN));
            }
            let col = &mut out[i];
            *col = (c, col.1.min(y0).min(y1), col.2.max(y0).max(y1));
            c += 1.0;
        }
    }
    out.retain(|c| c.1 <= c.2);
    out
}

/// La gráfica del periodo en `plot`, de cuando empezó a cuando se renueva: lo gastado según las
/// lecturas hasta `at` (línea y área, del color de su nivel) y, punteado, adónde lleva el ritmo
/// medio. Si se acaba antes de renovarse, el tramo sin cuota queda en rojo. En los semanales,
/// la inicial de cada día en `labels` (la y de su fila).
#[allow(clippy::too_many_arguments)]
fn draw_chart(
    ctx: &mut Ctx,
    plot: Rect,
    quota: Quota,
    history: &[Sample],
    pace: Option<Pace>,
    at: u64,
    surface: Color,
    labels: f32,
) {
    let (Some(start), Some(end)) = (quota.start(), quota.resets) else { return };
    let theme = ctx.theme;
    let s = ctx.scale;
    let line = s.round().max(1.0);
    let stroke = (1.5 * s).max(1.0);
    let span = end.saturating_sub(start).max(1) as f32;
    let px = |t: u64| plot.x + plot.w * (t.clamp(start, end) - start) as f32 / span;
    let top = plot.y + stroke;
    let base = plot.y + plot.h;
    let py = |used: u8| base - (base - top) * f32::from(used.min(100)) / 100.0;
    let right = plot.x + plot.w;
    let weekly = quota.period == Period::Week;

    // Una raya por día (en los mensuales, por semana) y, si se acaba antes, el tramo sin cuota.
    let marks = midnights(start, end);
    for &(m, wday) in &marks {
        if weekly || wday == 1 {
            ctx.frame.rect(L_TOP, px(m).round(), plot.y, line, plot.h, theme.fg.alpha(0.06));
        }
    }
    if let Some(Pace::RunsOut(out)) = pace {
        let x = px(out).round();
        ctx.rect(L_TOP, Rect::new(x, plot.y, right - x, plot.h), theme.error.alpha(0.1));
    }
    // El tope, a trazos, y la base.
    let dash = (3.0 * s).round();
    let mut x = plot.x;
    while x < right {
        ctx.frame.rect(L_TOP, x, (top - line / 2.0).round(), dash.min(right - x), line, theme.fg.alpha(0.22));
        x += 2.0 * dash;
    }
    ctx.frame.rect(L_TOP, plot.x, base - line, plot.w, line, theme.fg.alpha(0.12));

    // Lo gastado: al empezar el periodo, nada; luego, cada lectura.
    let used = 100 - quota.left;
    let mut points = vec![(px(start), base)];
    points.extend(history.iter().filter(|&&(t, _)| t > start && t <= at).map(|&(t, u)| (px(t), py(u))));
    if history.last().is_none_or(|&(t, _)| t != at) {
        points.push((px(at), py(used)));
    }
    let color = tint(theme, Some(quota));
    let cols = columns(&points);
    for &(x, high, _) in &cols {
        ctx.frame.rect(L_TOP, x, high, 1.0, base - high, color.alpha(0.16));
    }
    for &(x, high, low) in &cols {
        let r = Rect::new(x + 0.5 - stroke / 2.0, high - stroke / 2.0, stroke, low - high + stroke);
        ctx.rounded(L_TOP, r, stroke / 2.0, color);
    }

    // Adónde lleva el ritmo: puntos desde la última lectura.
    let (ax, ay) = (px(at), py(used));
    let target = match pace {
        Some(Pace::Lasts(by_end)) => Some((px(end), py(by_end), theme.muted)),
        Some(Pace::RunsOut(out)) => Some((px(out), top, theme.error)),
        _ => None,
    };
    if let Some((bx, by, ink)) = target {
        let (dx, dy) = (bx - ax, by - ay);
        let len = (dx * dx + dy * dy).sqrt();
        let (step, d) = (3.0 * stroke, 1.2 * stroke);
        let mut k = step;
        while k <= len {
            let (cx, cy) = (ax + dx * k / len, ay + dy * k / len);
            ctx.rounded(L_TOP, Rect::new(cx - d / 2.0, cy - d / 2.0, d, d), d / 2.0, ink);
            k += step;
        }
    }
    let dot = |ctx: &mut Ctx, x: f32, y: f32, c: Color| {
        let d = (6.0 * s).round();
        let cut = d + 2.0 * (1.5 * s).round();
        ctx.rounded(L_TOP, Rect::new(x - cut / 2.0, y - cut / 2.0, cut, cut), cut / 2.0, surface);
        ctx.rounded(L_TOP, Rect::new(x - d / 2.0, y - d / 2.0, d, d), d / 2.0, c);
    };
    if let Some((bx, by, ink)) = target.filter(|_| matches!(pace, Some(Pace::RunsOut(_)))) {
        dot(ctx, bx, by, ink);
    }
    dot(ctx, ax, ay, color);

    if !weekly {
        return;
    }
    // La inicial de cada día bajo su tramo (la de hoy, más clara); las que no caben, fuera.
    let letters: Vec<char> = t(S::UsageDays).chars().collect();
    let mut bounds = vec![(start, local_day(start).1)];
    bounds.extend(marks);
    bounds.push((end, 0));
    for w in bounds.windows(2) {
        let ((a, wday), (b, _)) = (w[0], w[1]);
        let Some(letter) = letters.get(wday) else { continue };
        let label = letter.to_string();
        let lw = ctx.text_width_in(&label, SMALL);
        let (xa, xb) = (px(a), px(b));
        if xb - xa < 2.0 * lw {
            continue;
        }
        let ink = if (a..b).contains(&at) { theme.fg } else { theme.muted };
        ctx.text(L_TOP, ((xa + xb - lw) / 2.0).round(), labels, &label, ink, SMALL);
    }
}

/// `minor` unidades de `currency` (céntimos con `exponent` 2) como escribe el dinero el idioma:
/// `pattern` con `¤` en el sitio del símbolo y `point` como separador decimal.
fn money_in(minor: u64, exponent: u8, currency: &str, pattern: &str, point: &str) -> String {
    let unit = 10u64.pow(exponent.into());
    let mut n = (minor / unit).to_string();
    if exponent > 0 {
        n = format!("{n}{point}{:0w$}", minor % unit, w = exponent.into());
    }
    let symbol = match currency {
        "EUR" => "€",
        "USD" => "$",
        "GBP" => "£",
        _ => return format!("{n} {currency}"),
    };
    pattern.replace("{}", &n).replace('¤', symbol)
}

fn money(minor: u64, credits: &Credits) -> String {
    money_in(minor, credits.exponent, &credits.currency, t(S::UsageMoney), t(S::UsageDecimal))
}

/// Alto del apartado de los créditos de uso al pie de la tarjeta.
fn credits_height(ctx: &Ctx, credits: &Credits) -> f32 {
    let u = ctx.fonts.cell(font::UI).h;
    let gap = (u * 0.45).round();
    let line = ctx.scale.round().max(1.0);
    let track = if credits.limit.is_some() { (4.0 * ctx.scale).round() + gap } else { 0.0 };
    gap + line + gap + u + gap + track + ctx.fonts.cell(SMALL).h
}

/// Los créditos de uso (lo que se paga aparte del plan) desde `y`: si pagan, cuánto se ha
/// gastado del límite de este mes y, si se sabe, cuánto queda.
fn draw_credits(ctx: &mut Ctx, credits: &Credits, x: f32, right: f32, y: f32, surface: Color) {
    let theme = ctx.theme;
    let s = ctx.scale;
    let u = ctx.fonts.cell(font::UI).h;
    let small = ctx.fonts.cell(SMALL).h;
    let gap = (u * 0.45).round();
    let line = s.round().max(1.0);
    let mut ty = y + gap;
    ctx.frame.rect(L_TOP, x, ty, right - x, line, theme.fg.alpha(0.1));
    ty += line + gap;
    let state = credits.state();
    let (status, ink) = match state {
        CreditsState::On => (S::UsageCreditsOn, theme.success),
        CreditsState::Empty => (S::UsageCreditsEmpty, theme.error),
        CreditsState::Capped => (S::UsageCreditsCapped, theme.error),
        CreditsState::Off => (S::UsageCreditsOff, theme.muted),
    };
    let status = t(status);
    let sw = ctx.text_width_in(status, SMALL);
    ctx.text(L_TOP, right - sw, ty + (u - small) / 2.0, status, ink, SMALL);
    let label = ctx.fit(t(S::UsageCredits), right - sw - gap - x, font::UI);
    ctx.text(L_TOP, x, ty, &label, theme.fg, font::UI);
    ty += u + gap;
    if let Some(limit) = credits.limit {
        let track = Rect::new(x, ty, right - x, (4.0 * s).round());
        ctx.rounded(L_TOP, track, track.h / 2.0, surface.mix(theme.fg, 0.14));
        let spent = if limit == 0 { 1.0 } else { (credits.used as f32 / limit as f32).min(1.0) };
        let w = (track.w * spent).round();
        if w > 0.0 {
            let left = 100 - (spent * 100.0).round() as u8;
            let fill = if state == CreditsState::On { level(theme, Some(left)) } else { theme.muted };
            ctx.rounded(L_TOP, Rect::new(x, ty, w, track.h), track.h.min(w) / 2.0, fill);
        }
        ty += track.h + gap;
    }
    let spent = match credits.limit {
        Some(limit) => tf(S::UsageCreditsOf, &[&money(credits.used, credits), &money(limit, credits)]),
        None => tf(S::UsageCreditsNoLimit, &[&money(credits.used, credits)]),
    };
    // Lo que queda: el saldo si el servicio lo da; sin saldo, nada.
    let left = match (credits.balance, state) {
        (Some(balance), _) => Some(balance),
        (None, CreditsState::Empty) => Some(0),
        _ => None,
    };
    let left = left.map(|b| tf(S::UsageCreditsLeft, &[&money(b, credits)]));
    let lw = left.as_ref().map_or(0.0, |l| ctx.text_width_in(l, SMALL) + gap);
    if let Some(left) = &left {
        ctx.text(L_TOP, right - lw + gap, ty, left, theme.fg, SMALL);
    }
    let spent = ctx.fit(&spent, right - x - lw, SMALL);
    ctx.text(L_TOP, x, ty, &spent, theme.muted, SMALL);
}

/// Primero las cuentas de los agentes abiertos y las que dicen cuánto les queda; el resto,
/// detrás (se llega a ellas desplazando la fila).
fn rank(account: &Account, open: &[Agent]) -> u8 {
    match (open.contains(&account.agent), account.quota.is_some()) {
        (true, true) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 3,
    }
}

/// La fila de cuentas: un hueco por agente, desplazable en horizontal si no caben todos.
#[derive(Default)]
pub(super) struct Strip {
    /// Las cuentas, en el orden en que se dibujaron.
    order: Vec<Agent>,
    /// Desplazamiento desde el principio de la fila, en píxeles.
    scroll: f32,
    /// Lo que se puede desplazar como mucho (0 si caben todas).
    max: f32,
    /// De un hueco al siguiente.
    step: f32,
    slot: f32,
    /// Ancho máximo de cada desvanecido de los bordes.
    fade: f32,
    /// Lo que se ve de la fila.
    view: Rect,
}

impl Strip {
    /// Rueda o gesto sobre la fila: la desplaza en horizontal, venga de lado o de arriba abajo.
    /// `None` si el puntero no está encima; si no, si se ha movido.
    pub(super) fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> Option<bool> {
        if !self.view.contains(x, y) {
            return None;
        }
        let d = if dx.abs() > dy.abs() { dx } else { dy };
        let new = (self.scroll - d).clamp(0.0, self.max);
        let moved = (new - self.scroll).abs() >= 0.5;
        self.scroll = new;
        Some(moved)
    }

    /// La cuenta que va tras `from` (antes, con `back`), dando la vuelta; desplaza la fila
    /// para que se vea.
    pub(super) fn next(&mut self, from: Option<Agent>, back: bool) -> Option<Agent> {
        let n = self.order.len();
        let i = from.and_then(|a| self.order.iter().position(|&v| v == a));
        let next = match (i, back) {
            _ if n == 0 => return None,
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.reveal(next);
        Some(self.order[next])
    }

    /// Desplaza lo justo para que se vea entera la cuenta de `agent`.
    pub(super) fn show(&mut self, agent: Agent) {
        if let Some(i) = self.order.iter().position(|&v| v == agent) {
            self.reveal(i);
        }
    }

    /// Desplaza lo justo para que el hueco `i` se vea entero, fuera de los desvanecidos.
    fn reveal(&mut self, i: usize) {
        let x = i as f32 * self.step;
        let lo = x + self.slot + self.fade - self.view.w;
        self.scroll = self.scroll.min(x - self.fade).max(lo).clamp(0.0, self.max);
    }

    /// Opacidad en la x de la pantalla `x`: se desvanece hacia cada borde detrás del que quedan
    /// cuentas, tanto más cuanto más queda escondido (como el título de una pestaña que no cabe).
    fn alpha(&self, x: f32) -> f32 {
        let (l, r) = (self.view.x, self.view.x + self.view.w);
        let (fl, fr) = (self.fade.min(self.scroll), self.fade.min(self.max - self.scroll));
        let side = |d: f32, w: f32| {
            if w < 0.5 {
                if d < 0.0 {
                    0.0
                } else {
                    1.0
                }
            } else {
                (d / w).clamp(0.0, 1.0)
            }
        };
        side(x - l, fl).min(side(r - x, fr))
    }
}

impl Sidebar {
    /// La fila de cuentas, encima del pie. Cada agente con sesión, con su logo como en las
    /// pestañas y, si se sabe, un anillo en la esquina con lo que le queda esta semana (o este
    /// mes, si su plan no tiene límite semanal); la tarjeta con el detalle sale al pasar por
    /// encima o al elegirla con el tabulador. Las que no caben quedan detrás de un desplazamiento
    /// horizontal, desvanecidas contra el borde.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_accounts(
        &mut self,
        ctx: &mut Ctx,
        row: Rect,
        pad: f32,
        slot: f32,
        accounts: &[Account],
        open: &[Agent],
        bg: Color,
    ) {
        let s = ctx.scale;
        let line = s.round().max(1.0);
        let theme = ctx.theme;
        ctx.rect(L_PANE_UI, row, bg);
        ctx.frame.rect(L_PANE_UI, row.x, row.y, row.w, line, theme.border);

        let mut sorted: Vec<&Account> = accounts.iter().collect();
        crate::sort::by_key(&mut sorted, |a| rank(a, open));
        let strip = &mut self.strip;
        strip.order = sorted.iter().map(|a| a.agent).collect();
        strip.slot = slot;
        strip.step = slot + (2.0 * s).round();
        strip.fade = (slot * 1.2).round();
        strip.view = Rect::new(row.x + pad, row.y + line, row.w - 2.0 * pad, row.h - line);
        let total = sorted.len() as f32 * strip.step - (strip.step - slot);
        strip.max = (total - strip.view.w).max(0.0);
        strip.scroll = strip.scroll.clamp(0.0, strip.max);

        let view = strip.view;
        let (l, r) = (view.x, view.x + view.w);
        let logo = (14.0 * s).round();
        let y = (view.y + (view.h - slot) / 2.0).round();
        // La cuenta bajo el ratón manda sobre la elegida con el teclado.
        let hovered = match self.hover {
            Some(Hit::Account(a)) => Some(a),
            _ => None,
        };
        let shown = hovered.or(self.account);
        let mut detail = None;
        let mut kept = false;
        for (i, account) in sorted.iter().enumerate() {
            let strip = &self.strip;
            let x = (l + i as f32 * strip.step - strip.scroll).round();
            if x + slot <= l || x >= r {
                continue;
            }
            let fade = |px: f32| strip.alpha(px);
            let mid = fade(x + slot / 2.0);
            // Lo que se ve del hueco: el resto queda tras el borde.
            let seen = Rect::new(x.max(l), y, (x + slot).min(r) - x.max(l), slot);
            let hit = Hit::Account(account.agent);
            let selected = self.account == Some(account.agent);
            let lit = selected || self.hover == Some(hit);
            let under = if lit { bg.mix(theme.fg, if selected { 0.1 } else { 0.06 }) } else { bg };
            if lit {
                ctx.rounded(L_PANE_UI, seen, (6.0 * s).round(), under.alpha(mid));
            }
            // Como las pestañas de fondo: las cuentas que no se usan, apagadas.
            let used = rank(account, open) < 3;
            let (ink, own) = if lit || used { (theme.fg, 1.0) } else { (theme.muted, 0.8) };
            let lx = (x + (slot - logo) / 2.0).round();
            let ly = (y + (slot - logo) / 2.0).round();
            let (g_ink, g_own) = ctx.renderer.logo(account.agent, logo as u32);
            if let Some(g) = g_ink {
                ctx.frame.glyph_fade(L_PANE_UI, &g, lx, ly, ink, fade);
            }
            if let Some(g) = g_own {
                ctx.frame.glyph_fade(L_PANE_UI, &g, lx, ly, theme.fg.alpha(own), fade);
            }
            if let Some(quota) = account.quota {
                // En la esquina de arriba a la derecha, un anillo con lo que queda: el arco, del
                // color de su nivel, sobre la pista entera. Lo separa del logo un hueco del
                // color de debajo, como la insignia de las pestañas.
                let d = (10.0 * s).round();
                let cut = d + 2.0 * (1.5 * s).round().max(1.0);
                let (mx, my) = ((lx + logo).round(), ly.round());
                ctx.rounded(L_UI, Rect::new(mx - cut / 2.0, my - cut / 2.0, cut, cut), cut / 2.0, under.alpha(mid));
                let (gx, gy) = ((mx - d / 2.0).round(), (my - d / 2.0).round());
                if let Some(g) = ctx.renderer.ring(d as u32, 100) {
                    ctx.frame.glyph_fade(L_UI, &g, gx, gy, theme.fg.alpha(0.16), fade);
                }
                if let Some(g) = ctx.renderer.ring(d as u32, quota.left) {
                    ctx.frame.glyph_fade(L_UI, &g, gx, gy, tint(theme, Some(quota)), fade);
                }
            }
            self.hits.push((seen, hit));
            kept |= selected;
            if shown == Some(account.agent) {
                detail = Some(*account);
            }
        }
        if !kept {
            self.account = None;
        }
        if let Some(account) = detail {
            // La que sale solo por el ratón no recoge clics: desaparece en cuanto se va.
            let pinned = hovered != Some(account.agent);
            self.draw_account_detail(ctx, row, account, bg, pinned);
        }
    }

    fn draw_account_detail(&mut self, ctx: &mut Ctx, row: Rect, account: &Account, bg: Color, pinned: bool) {
        let theme = ctx.theme;
        let u = ctx.fonts.cell(font::UI).h;
        let small = ctx.fonts.cell(SMALL).h;
        let s = ctx.scale;
        let pad = (u * 0.7).round();
        let inset = (ctx.fonts.cell_w * 0.7).round();
        let gap = (u * 0.45).round();
        let line = s.round().max(1.0);
        let quota = account.quota;
        let hero = font::UI | font::HERO;
        let big = ctx.fonts.cell(hero);
        let mut rows = if quota.is_some() { u + big.h + small + gap * 3.0 + 4.0 * s } else { 2.0 * u + gap };
        // Debajo, la gráfica del periodo (si se sabe cuándo empezó) y adónde lleva el ritmo.
        let chart = quota.filter(|q| q.start().is_some());
        let at = account.history.last().map_or_else(crate::restore::now_secs, |r| r.0);
        let pace = chart.and_then(|q| q.pace(at));
        let plot_h = (u * CHART).round();
        let days = if chart.is_some_and(|q| q.period == Period::Week) { gap * 0.4 + small } else { 0.0 };
        if chart.is_some() {
            rows += gap + plot_h + days + if pace.is_some() { gap + small } else { 0.0 };
        }
        let credits = account.credits.as_ref();
        let credits_h = credits.map_or(0.0, |c| credits_height(ctx, c));
        let h = rows + credits_h + 2.0 * pad;
        let y = (row.y - h - gap).max(0.0);
        let card = Rect::new(row.x + inset, y, row.w - 2.0 * inset, h);
        let radius = (u * 0.6).round();
        ctx.rounded(L_TOP, Rect::new(card.x, y + 2.0 * s, card.w, h), radius, Color([0.0, 0.0, 0.0, 0.17]));
        ctx.rounded(L_TOP, card, radius, bg.mix(theme.fg, 0.17));
        let surface = bg.mix(theme.fg, if theme.dark { 0.038 } else { 0.018 });
        ctx.rounded(
            L_TOP,
            Rect::new(card.x + line, y + line, card.w - 2.0 * line, h - 2.0 * line),
            radius - line,
            surface,
        );
        if pinned {
            self.hits.push((card, Hit::AccountDetail));
        }
        let x = card.x + pad;
        let right = card.x + card.w - pad;
        if let Some(c) = credits {
            draw_credits(ctx, c, x, right, y + h - pad - credits_h, surface);
        }
        let mut ty = y + pad;
        crate::draw::draw_logo(ctx, L_TOP, account.agent, x, ty, u, theme.fg, 1.0);
        let name = agent_name(account.agent);
        let status = t(S::UsageSignedIn);
        let sx = right - ctx.text_width_in(status, SMALL);
        let name = ctx.fit(&name, sx - x - u - 2.0 * gap, font::UI | font::BOLD);
        ctx.text(L_TOP, x + u + gap, ty, &name, theme.fg, font::UI | font::BOLD);
        ctx.text(L_TOP, sx, ty + (u - small) / 2.0, status, theme.muted, SMALL);
        ty += u + gap;
        let Some(week) = quota else {
            ctx.text(L_TOP, x, ty, t(S::UsageUnavailable), theme.muted, font::UI);
            return;
        };
        let left = format!("{}%", week.left);
        let left_width = ctx.text_width_in(&left, hero);
        ctx.text(L_TOP, x, ty, &left, theme.fg, hero);
        let tx = x + left_width + gap;
        let period = match week.period {
            Period::Week => S::UsageWeekly,
            Period::Month => S::UsageMonthly,
        };
        let label = ctx.fit(t(period), right - tx, SMALL);
        ctx.text(L_TOP, tx, ty + big.baseline - ctx.fonts.cell(SMALL).baseline, &label, theme.muted, SMALL);
        ty += big.h + gap;
        let track = Rect::new(x, ty, right - x, (4.0 * s).round());
        ctx.rounded(L_TOP, track, track.h / 2.0, surface.mix(theme.fg, 0.14));
        let w = track.w * f32::from(week.left) / 100.0;
        if w > 0.0 {
            ctx.rounded(L_TOP, Rect::new(x, ty, w, track.h), (track.h.min(w)) / 2.0, tint(theme, quota));
        }
        ty += track.h + gap;
        let used = tf(S::UsageUsed, &[&(100 - week.left)]);
        ctx.text(L_TOP, x, ty, &used, theme.muted, SMALL);
        if let Some(at) = week.resets {
            let reset = tf(S::UsageResets, &[&crate::restore::local_time(at, t(S::UsageResetFormat))]);
            let room = right - x - ctx.text_width_in(&used, SMALL) - gap;
            let reset = ctx.fit(&reset, room, SMALL);
            ctx.text(L_TOP, right - ctx.text_width_in(&reset, SMALL), ty, &reset, theme.muted, SMALL);
        }
        let Some(quota) = chart else { return };
        ty += small + gap;
        let plot = Rect::new(x, ty, right - x, plot_h);
        draw_chart(ctx, plot, quota, &account.history, pace, at, surface, ty + plot_h + gap * 0.4);
        ty += plot_h + days + gap;
        let format = t(S::UsageResetFormat);
        let (text, ink) = match pace {
            Some(Pace::Early) => (t(S::UsagePaceEarly).to_owned(), theme.muted),
            Some(Pace::Lasts(by_end)) => (tf(S::UsagePaceLasts, &[&by_end]), theme.muted),
            Some(Pace::RunsOut(out)) => {
                (tf(S::UsagePaceRunsOut, &[&crate::restore::local_time(out, format)]), theme.error)
            },
            None => return,
        };
        let text = ctx.fit(&text, right - x, SMALL);
        ctx.text(L_TOP, x, ty, &text, ink, SMALL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(n: usize) -> Strip {
        Strip {
            order: (0..n).map(|_| Agent::Claude).collect(),
            step: 30.0,
            slot: 28.0,
            fade: 20.0,
            view: Rect::new(0.0, 0.0, 100.0, 30.0),
            max: (n as f32 * 30.0 - 2.0 - 100.0).max(0.0),
            scroll: 0.0,
        }
    }

    #[test]
    fn money_is_written_as_each_language_does() {
        assert_eq!(money_in(207, 2, "EUR", "{} ¤", ","), "2,07 €");
        assert_eq!(money_in(4250, 2, "EUR", "¤{}", "."), "€42.50");
        assert_eq!(money_in(5, 2, "USD", "¤{}", "."), "$0.05");
        assert_eq!(money_in(1200, 0, "JPY", "¤{}", "."), "1200 JPY");
    }

    #[test]
    fn a_polyline_covers_each_column_it_crosses() {
        let cols = columns(&[(0.0, 10.0), (4.0, 6.0), (5.5, 6.0)]);
        assert_eq!(cols.len(), 6);
        assert_eq!(cols[0], (0.0, 9.0, 10.0));
        assert_eq!(cols[3], (3.0, 6.0, 7.0));
        assert_eq!(cols[5], (5.0, 6.0, 6.0));
        assert!(columns(&[]).is_empty());
    }

    #[test]
    fn midnights_fall_on_local_day_boundaries() {
        let start = 1_795_000_000;
        let marks = midnights(start, start + 7 * DAY);
        assert!((6..=7).contains(&marks.len()), "{marks:?}");
        for w in marks.windows(2) {
            let ((a, da), (b, db)) = (w[0], w[1]);
            assert!((23 * 3600..=25 * 3600).contains(&(b - a)));
            assert_eq!(db, (da + 1) % 7);
        }
        for &(m, _) in &marks {
            assert_eq!((m as i64 + local_day(m).0).rem_euclid(DAY as i64), 0);
        }
    }

    #[test]
    fn the_strip_scrolls_sideways_within_its_bounds() {
        let mut s = strip(8);
        assert_eq!(s.wheel(500.0, 10.0, -40.0, 0.0), None);
        // Un gesto vertical también la mueve; no pasa de los extremos.
        assert_eq!(s.wheel(10.0, 10.0, 0.0, -40.0), Some(true));
        assert_eq!(s.scroll, 40.0);
        assert_eq!(s.wheel(10.0, 10.0, -1000.0, 0.0), Some(true));
        assert_eq!(s.scroll, s.max);
        assert_eq!(s.wheel(10.0, 10.0, 1000.0, 0.0), Some(true));
        assert_eq!(s.scroll, 0.0);
        assert_eq!(s.wheel(10.0, 10.0, 5.0, 0.0), Some(false));
    }

    #[test]
    fn edges_fade_only_where_accounts_hide() {
        let mut s = strip(8);
        assert_eq!(s.alpha(1.0), 1.0);
        assert!(s.alpha(99.0) < 0.1);
        s.scroll = s.max;
        assert!(s.alpha(1.0) < 0.1);
        assert_eq!(s.alpha(99.0), 1.0);
        let mut few = strip(2);
        few.scroll = 0.0;
        assert_eq!((few.alpha(1.0), few.alpha(99.0)), (1.0, 1.0));
    }

    #[test]
    fn choosing_an_account_brings_it_into_view() {
        let mut s = strip(8);
        s.reveal(7);
        assert_eq!(s.scroll, s.max);
        s.reveal(0);
        assert_eq!(s.scroll, 0.0);
        s.reveal(4);
        let x = 4.0 * s.step - s.scroll;
        assert!(x >= s.fade && x + s.slot <= s.view.w - s.fade + 0.5, "{x}");
    }
}
