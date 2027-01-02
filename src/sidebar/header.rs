//! Sidebar header: three stacked blocks, all matching the list row highlight box
//! (edge-to-edge minus margin), so header blocks and list items share the same columns:
//! icons in the logo lane and labels where titles start.
//!
//! - Top, primary action: new session, a borderless button (only highlighted on hover) with
//!   its shortcut; beside it, a square new-project button. In Archived view: back (`esc`) and
//!   trash; in Files view: back and fold all folders.
//! - Middle, search input: a sunken field, with its open shortcut (`⇧⌘F`) on the right and
//!   `esc` while typing.
//! - Bottom, filters: a segmented control showing each list state indicator (the yellow dot
//!   for waiting agents, the spinning ring for working agents) and counts.

use super::{Filter, Hit, Sidebar, View, FILTERS};
use crate::agentstatus::State;
use crate::config::Color;
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::{L_CURSOR, L_PANE_UI, L_TERM};
use crate::smart;

/// List columns (see `SmartPane::draw_agents`) that the header aligns with.
struct Cols {
    /// Block edges, matching the row highlight bounds.
    left: f32,
    right: f32,
    /// Center of the logos: the icon lane.
    axis: f32,
    /// Where titles start.
    text: f32,
}

impl Cols {
    fn new(ctx: &Ctx, rect: Rect) -> Cols {
        let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
        let line = ctx.scale.round().max(1.0);
        let pad = (cw * 1.5).round();
        let inset = (cw * 0.6).round();
        let logo = (ch * 1.05).round();
        Cols {
            left: rect.x + inset,
            right: rect.x + rect.w - line - inset,
            axis: rect.x + pad + logo / 2.0,
            text: rect.x + pad + logo + (cw * 1.2).round(),
        }
    }
}

/// Visual style of a block: fill and border as a blend of the sidebar background with text
/// color (or, for `Sunken`, with the terminal background to recess it).
#[derive(Clone, Copy)]
enum Look {
    /// Raised: the active filter segment.
    Raised { over: bool },
    /// Sunken: the search field and the filter track.
    Sunken { over: bool, focus: bool },
    /// Tinted with a specific color (the armed trash button).
    Tinted(Color),
}

impl Sidebar {
    /// Draws the header starting at `y` (below the window button strip) and returns where the
    /// list starts. `archived`: number of archived conversations.
    pub(super) fn draw_header(
        &mut self,
        ctx: &mut Ctx,
        rect: Rect,
        y: f32,
        data: &smart::Data,
        archived: usize,
        bg: Color,
    ) -> f32 {
        let c = Cols::new(ctx, rect);
        let u = ctx.fonts.cell(font::UI).h;
        let h = (u * 1.9).round();
        let actions = Rect::new(c.left, y.round(), c.right - c.left, h);
        self.draw_actions(ctx, &c, actions, archived, bg);
        let search = Rect::new(c.left, actions.y + h + (u * 0.55).round(), actions.w, h);
        self.draw_search(ctx, &c, search, bg);
        let below = search.y + search.h;
        if self.view != View::Agents {
            return (below + u * 0.5).round();
        }
        let tabs = Rect::new(c.left, below + (u * 0.45).round(), actions.w, (u * 1.75).round());
        self.draw_filters(ctx, tabs, data, bg);
        (tabs.y + tabs.h + u * 0.2).round()
    }

    /// Draws a block's background on `layer` and returns its fill color (what sits behind its
    /// contents, since keycaps are opaque).
    fn surface(ctx: &mut Ctx, layer: usize, r: Rect, radius: f32, bg: Color, look: Look) -> Color {
        let theme = ctx.theme;
        let fg = theme.fg;
        let (fill, edge) = match look {
            Look::Raised { over } => {
                let f = if over { 0.11 } else { 0.07 };
                (bg.mix(fg, f), bg.mix(fg, f + if theme.dark { 0.06 } else { 0.1 }))
            },
            Look::Sunken { over, focus } => {
                let e = if focus {
                    0.3
                } else if over {
                    0.15
                } else {
                    0.08
                };
                (bg.mix(theme.bg, if theme.dark { 0.6 } else { 0.8 }), bg.mix(fg, e))
            },
            Look::Tinted(c) => (bg.mix(c, 0.16), bg.mix(c, 0.45)),
        };
        let line = (ctx.scale * 0.5).round().max(1.0);
        ctx.rounded(layer, r, radius, edge);
        let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line);
        ctx.rounded(layer, inner, radius - line, fill);
        fill
    }

    /// Compact header shortcut aligned to the label's baseline. Returns the remaining width
    /// for the label, prioritizing `min_text` in narrow sidebars.
    fn shortcut(ctx: &mut Ctx, row: Rect, left: f32, min_text: f32, keys: &str, over: bool) -> f32 {
        let ui = ctx.fonts.cell(font::UI);
        let style = font::UI | font::SMALL;
        let right = row.x + row.w - (ui.h * 0.7).round();
        let keys = crate::os::key_label(keys);
        let x = right - ctx.text_width_in(&keys, style);
        if keys.is_empty() || x - ui.h < left + min_text {
            return right - left;
        }
        let ty = (row.y + (row.h - ui.h) / 2.0).round();
        let y = ty + (ui.baseline - ctx.fonts.cell(style).baseline).round();
        let color = if over { ctx.theme.fg.mix(ctx.theme.muted, 0.5) } else { ctx.theme.muted };
        ctx.text(L_PANE_UI, x.round(), y, &keys, color, style);
        x - ui.h - left
    }

    /// Header button: icon in the icon lane (centered if square), label in the title column,
    /// and shortcut keys at the right if they fit.
    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        ctx: &mut Ctx,
        c: &Cols,
        r: Rect,
        icon: Icon,
        label: &str,
        keys: &str,
        hit: Hit,
        tint: Option<Color>,
        bg: Color,
    ) {
        let theme = ctx.theme;
        let u = ctx.fonts.cell(font::UI).h;
        let over = self.hover == Some(hit);
        let radius = (7.0 * ctx.scale).round();
        // No background: only a subtle fill on hover (or the armed trash tint).
        match tint {
            Some(c) => {
                Self::surface(ctx, L_PANE_UI, r, radius, bg, Look::Tinted(c));
            },
            None if over => ctx.rounded(L_PANE_UI, r, radius, bg.mix(theme.fg, 0.07)),
            None => {},
        }
        let color = tint.unwrap_or(if over || !label.is_empty() { theme.fg } else { theme.muted });
        let isz = (u * 0.85).round();
        let mid = r.y + r.h / 2.0;
        let ix = if label.is_empty() { r.x + (r.w - isz) / 2.0 } else { c.axis - isz / 2.0 };
        if let Some(g) = ctx.renderer.icon(icon, isz as u32) {
            ctx.frame.glyph(L_PANE_UI, &g, ix.round(), (mid - isz / 2.0).round(), color);
        }
        if !label.is_empty() {
            let lw = ctx.text_width_in(label, font::UI);
            let room = Self::shortcut(ctx, r, c.text, lw, keys, over);
            let ty = (mid - u / 2.0).round();
            let label = ctx.fit(label, room, font::UI);
            ctx.text(L_PANE_UI, c.text.round(), ty, &label, color, font::UI);
        }
        self.hits.push((r, hit));
    }

    /// Top row. In Agents view: new session and, on the right, new project. In Archived view:
    /// back to agents and the trash button (tinted red after the first click).
    fn draw_actions(&mut self, ctx: &mut Ctx, c: &Cols, row: Rect, archived: usize, bg: Color) {
        let gap = (ctx.fonts.cell(font::UI).h * 0.4).round();
        let (icon, label, keys, hit) = match self.view {
            View::Agents => (Icon::SquarePen, t(S::SideNewSession), "⇧⌘T", Hit::NewSession),
            View::Archived | View::Files => (Icon::ArrowLeft, t(S::SideBackToAgents), "esc", Hit::Back),
        };
        let side = match self.view {
            View::Agents => Some((Icon::FolderPlus, Hit::NewProject, None)),
            View::Archived if archived > 0 => {
                Some((Icon::Trash, Hit::EmptyArchive, self.armed.then_some(ctx.theme.error)))
            },
            View::Files if self.tree.any_expanded() => Some((Icon::Fold, Hit::FoldAll, None)),
            View::Archived | View::Files => None,
        };
        let mut end = row.x + row.w;
        if let Some((sicon, shit, tint)) = side {
            let r = Rect::new(end - row.h, row.y, row.h, row.h);
            self.button(ctx, c, r, sicon, "", "", shit, tint, bg);
            end = r.x - gap;
        }
        let r = Rect::new(row.x, row.y, end - row.x, row.h);
        self.button(ctx, c, r, icon, label, keys, hit, None, bg);
    }

    /// Search field: magnifying glass in the icon lane and query text in the title column.
    /// Shows the open shortcut on the right, or `esc` while typing (clears query, or exits if empty).
    fn draw_search(&mut self, ctx: &mut Ctx, c: &Cols, row: Rect, bg: Color) {
        let theme = ctx.theme;
        let ui = ctx.fonts.cell(font::UI);
        let line = ctx.scale.round().max(1.0);
        let mid = row.y + row.h / 2.0;
        let active = self.searching && self.focused;
        let over = matches!(self.hover, Some(Hit::Search | Hit::Clear));
        let radius = (7.0 * ctx.scale).round();
        // Below `L_CURSOR` (the fill is opaque); otherwise it would cover the caret.
        let fill = Self::surface(ctx, L_TERM, row, radius, bg, Look::Sunken { over, focus: active });

        let isz = (ui.h * 0.8).round();
        if let Some(g) = ctx.renderer.icon(Icon::Search, isz as u32) {
            let ic = if active { theme.fg } else { theme.muted };
            ctx.frame.glyph(L_PANE_UI, &g, (c.axis - isz / 2.0).round(), (mid - isz / 2.0).round(), ic);
        }
        let room = if active {
            let kpad = ((row.h - ctx.keys_width("/")) / 2.0).round();
            let right = row.x + row.w - kpad;
            let key_over = self.hover == Some(Hit::Clear);
            ctx.keys(L_PANE_UI, "esc", right, mid, fill, if key_over { theme.fg } else { theme.muted });
            let end = right - ctx.keys_width("esc") - ui.h * 0.6;
            self.hits.push((Rect::new(row.x, row.y, end - row.x, row.h), Hit::Search));
            self.hits.push((Rect::new(end, row.y, row.x + row.w - end, row.h), Hit::Clear));
            end - c.text
        } else {
            self.hits.push((row, Hit::Search));
            Self::shortcut(ctx, row, c.text, ui.h * 2.0, "⇧⌘F", over)
        };

        let ty = (mid - ui.h / 2.0).round();
        let shown = if self.query.is_empty() {
            let ph = match self.view {
                View::Agents => S::SideSearch,
                View::Archived => S::SideSearchArchived,
                View::Files => S::SideSearchFiles,
            };
            let ph = ctx.fit(t(ph), room, font::UI);
            ctx.text(L_PANE_UI, c.text, ty, &ph, theme.muted, font::UI);
            String::new()
        } else {
            let q = ctx.fit_tail(&self.query, room, font::UI);
            ctx.text(L_PANE_UI, c.text, ty, &q, theme.fg, font::UI);
            q
        };
        if active {
            // Drawn on the terminal cursor layer using its cell so it blinks identically (see `crate::blink`).
            let cx = (c.text + ctx.text_width_in(&shown, font::UI)).round();
            let caret_h = (ui.h * 1.05).round();
            let cy = (mid - caret_h / 2.0).round();
            ctx.frame.rect(L_CURSOR, cx, cy, line, caret_h, theme.fg);
            ctx.frame.cursor_cell = Some([cx, cy, line, caret_h]);
        }
    }

    /// Filters: a sunken track split in three, with the active segment raised. Each shows the
    /// list state indicator and a small agent count; if space is tight, counts drop first, then
    /// indicators.
    fn draw_filters(&mut self, ctx: &mut Ctx, row: Rect, data: &smart::Data, bg: Color) {
        let theme = ctx.theme;
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let u = ui.h;
        let s = ctx.scale;
        let radius = (7.0 * s).round();
        let track = Self::surface(ctx, L_PANE_UI, row, radius, bg, Look::Sunken { over: false, focus: false });
        let count = |st: Option<State>| data.agents.iter().filter(|a| st.is_none_or(|st| a.status.state == st)).count();
        let segs = FILTERS.len() as f32;
        let lip = (2.0 * s).round();
        let seg_w = ((row.w - 2.0 * lip) / segs).floor();
        let (mark, mark_gap, num_gap) = ((u * 0.62).round(), (u * 0.35).round(), (u * 0.3).round());
        let small_font = font::UI | font::SMALL;
        // Labels are one size smaller than the rest of the UI.
        let label_font = font::UI | font::COMPACT;
        let label = ctx.fonts.cell(label_font);
        let items: Vec<(Filter, usize, f32, String, f32)> = FILTERS
            .iter()
            .map(|&f| {
                let n = count(match f {
                    Filter::All => None,
                    Filter::Waiting => Some(State::Waiting),
                    Filter::Working => Some(State::Working),
                });
                let num = if n > 0 { n.to_string() } else { String::new() };
                let nw = if num.is_empty() { 0.0 } else { num_gap + ctx.text_width_in(&num, small_font) };
                (f, n, ctx.text_width_in(f.label(), label_font), num, nw)
            })
            .collect();
        let inner = seg_w - 2.0 * (u * 0.4).round();
        let marked = |f: Filter| f != Filter::All;
        let fits = |marks: bool, nums: bool| {
            items.iter().all(|(f, _, lw, _, nw)| {
                lw + if nums { *nw } else { 0.0 } + if marks && marked(*f) { mark + mark_gap } else { 0.0 } <= inner
            })
        };
        let (marks, nums) = if fits(true, true) {
            (true, true)
        } else if fits(true, false) {
            (true, false)
        } else {
            (false, false)
        };
        let ty = (row.y + (row.h - label.h) / 2.0).round();
        let mid = row.y + row.h / 2.0;
        for (i, (f, n, lw, num, nw)) in items.iter().enumerate() {
            let x0 = row.x + lip + i as f32 * seg_w;
            // Last segment extends to the end (compensating for `seg_w` rounding).
            let w = if i + 1 == FILTERS.len() { row.x + row.w - lip - x0 } else { seg_w };
            let seg = Rect::new(x0.round(), row.y + lip, w.round(), row.h - 2.0 * lip);
            let (on, over) = (self.filter == *f, self.hover == Some(Hit::Tab(i)));
            if on {
                Self::surface(ctx, L_PANE_UI, seg, radius - lip, bg, Look::Raised { over: true });
            } else if over {
                ctx.rounded(L_PANE_UI, seg, radius - lip, track.mix(theme.fg, 0.05));
            }
            let with_mark = marks && marked(*f);
            let content = lw + if nums { *nw } else { 0.0 } + if with_mark { mark + mark_gap } else { 0.0 };
            let mut x = (seg.x + (seg.w - content) / 2.0).round();
            if with_mark {
                let (cx, cy) = (x + mark / 2.0, mid.round());
                match f {
                    Filter::Waiting => {
                        // Same yellow as waiting rows (`smart::state_color`); dimmed when empty.
                        let d = (mark * 0.7).round();
                        let dc = if *n > 0 { theme.ansi[3] } else { theme.muted.alpha(0.5) };
                        ctx.rounded(
                            L_PANE_UI,
                            Rect::new((cx - d / 2.0).round(), (cy - d / 2.0).round(), d, d),
                            d / 2.0,
                            dc,
                        );
                    },
                    _ => {
                        let rc = if *n > 0 { theme.fg.mix(theme.muted, 0.35) } else { theme.muted.alpha(0.5) };
                        crate::draw::draw_ring_spinner(
                            ctx,
                            L_PANE_UI,
                            cx,
                            cy,
                            mark,
                            if *n > 0 { data.spin } else { 0 },
                            rc,
                        );
                    },
                }
                x += mark + mark_gap;
            }
            let lc = if on || over { theme.fg } else { theme.muted };
            ctx.text(L_PANE_UI, x, ty, f.label(), lc, label_font);
            if nums && !num.is_empty() {
                let nx = (x + lw + num_gap).round();
                ctx.text(L_PANE_UI, nx, ty + (label.baseline - small.baseline).round(), num, theme.muted, small_font);
            }
            self.hits.push((seg, Hit::Tab(i)));
        }
    }
}
