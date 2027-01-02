//! Branch menu: clicking the branch chip in the prompt opens a dropdown of the repo's branches
//! with a search box. Current branch first, then local branches (most recently touched first),
//! and finally remote branches without a local counterpart. Picking one types `git switch` into
//! the pane's shell as if you had typed it: you see the command, its output, and the prompt updates.
//!
//! Like the history menu, this module owns the list, filtering, and drawing; actions to perform
//! come back as an `Intent` and are executed by `App` (`app/branchglue.rs`).

use std::path::Path;

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::config::Color;
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, tf, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::palette::Fuzzy;
use crate::renderer::L_TOP;

/// Rows visible at once (scrolls beyond this).
const MAX_ROWS: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub struct Branch {
    /// `main`, or `origin/main` if remote.
    pub name: String,
    /// Byte length of the remote prefix and its slash (`origin/`): 0 if local.
    pub remote: usize,
    pub current: bool,
    /// Last commit timestamp (Unix seconds).
    pub when: Option<u64>,
}

/// Branches of the repo at `cwd` (see `parse`).
pub fn list(cwd: &Path) -> Result<Vec<Branch>, String> {
    let format = "--format=%(HEAD)%09%(refname)%09%(committerdate:unix)%09%(symref)";
    let out = crate::diff::git(cwd, &["for-each-ref", "--sort=-committerdate", format, "refs/heads", "refs/remotes"])?;
    Ok(parse(&String::from_utf8_lossy(&out)))
}

/// Parses `git for-each-ref` output: current first, then local branches and remote-only branches
/// (both sorted by date as returned). Drops `origin/HEAD` entries, which only point to another ref.
fn parse(out: &str) -> Vec<Branch> {
    let mut local = Vec::new();
    let mut remote = Vec::new();
    for l in out.lines() {
        let mut f = l.split('\t');
        let (Some(head), Some(refname), when, symref) = (f.next(), f.next(), f.next(), f.next()) else { continue };
        let when = when.and_then(|w| w.trim().parse().ok());
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            let current = head == "*";
            local.push(Branch { name: name.to_string(), remote: 0, current, when });
        } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
            if symref.is_some_and(|s| !s.is_empty()) || name.ends_with("/HEAD") {
                continue;
            }
            let Some(slash) = name.find('/') else { continue };
            remote.push(Branch { name: name.to_string(), remote: slash + 1, current: false, when });
        }
    }
    remote.retain(|r| !local.iter().any(|l| l.name == r.name[r.remote..]));
    if let Some(i) = local.iter().position(|b| b.current) {
        let cur = local.remove(i);
        local.insert(0, cur);
    }
    local.extend(remote);
    local
}

/// Shell argument: as-is if it only uses standard branch-name characters; otherwise single-quoted.
fn quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._/-+@=,".contains(c)) {
        s.to_string()
    } else {
        crate::input::quoted(s)
    }
}

/// Command to switch to that branch: `None` if it is already current. A remote branch creates a
/// local tracking branch.
pub fn switch_command(b: &Branch, _shell: &str) -> Option<String> {
    if b.current || b.name.is_empty() || b.name.starts_with('-') || b.name.contains(char::is_control) {
        return None;
    }
    let track = if b.remote == 0 { "" } else { "--track " };
    #[cfg(windows)]
    if matches!(_shell, "pwsh" | "powershell" | "cmd") {
        let name = crate::pane::windows::argument(_shell, &b.name)?;
        return Some(format!("git switch {track}{name}"));
    }
    Some(format!("git switch {track}{}", quote(&b.name)))
}

/// What `App` needs to do after a menu event.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Close,
    /// Write this command into the pane's shell and run it.
    Switch(Branch),
}

pub struct BranchMenu {
    pub pane: usize,
    /// Used to tell whether late-arriving branch results belong to this menu.
    pub id: u64,
    /// The chip it hangs from, in pixels relative to the pane (moves with the pane).
    anchor: Rect,
    branches: Vec<Branch>,
    /// Error message from git if listing failed.
    error: Option<String>,
    query: String,
    /// Indices into `branches` matching the filter, best first.
    results: Vec<usize>,
    selected: usize,
    /// First visible row.
    top: usize,
    /// Rows that fit in the last draw.
    shown: usize,
    hover: Option<usize>,
    /// Drawn geometry: the menu rect and each row with its position in `results`.
    rect: Rect,
    rows: Vec<(usize, Rect)>,
    wheel: f32,
    now: u64,
}

impl BranchMenu {
    pub fn new(pane: usize, id: u64, anchor: Rect, branches: Result<Vec<Branch>, String>) -> BranchMenu {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut m = BranchMenu {
            pane,
            id,
            anchor,
            branches: Vec::new(),
            error: None,
            query: String::new(),
            results: Vec::new(),
            selected: 0,
            top: 0,
            shown: MAX_ROWS,
            hover: None,
            rect: Rect::default(),
            rows: Vec::new(),
            wheel: 0.0,
            now,
        };
        m.fill(branches);
        m
    }

    /// Populates branches (or why they are missing) without losing any filter query already typed.
    pub fn fill(&mut self, branches: Result<Vec<Branch>, String>) {
        (self.branches, self.error) = match branches {
            Ok(b) => (b, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        self.refilter();
    }

    fn refilter(&mut self) {
        self.selected = 0;
        self.top = 0;
        self.hover = None;
        let q = self.query.trim();
        if q.is_empty() {
            self.results = (0..self.branches.len()).collect();
            return;
        }
        let f = Fuzzy::new(q);
        let mut scored: Vec<(i32, usize)> =
            self.branches.iter().enumerate().filter_map(|(i, b)| Some((f.score(&b.name)?, i))).collect();
        crate::sort::by(&mut scored, |a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.results = scored.into_iter().map(|(_, i)| i).collect();
    }

    fn move_by(&mut self, delta: i32) {
        let n = self.results.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as i32 + delta).clamp(0, n as i32 - 1) as usize;
        let rows = self.shown.max(1);
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + rows {
            self.top = self.selected + 1 - rows;
        }
    }

    fn pick(&self, pos: usize) -> Intent {
        let Some(b) = self.results.get(pos).map(|&i| &self.branches[i]) else { return Intent::None };
        if b.current {
            Intent::Close
        } else {
            Intent::Switch(b.clone())
        }
    }

    /// Keys while the menu is open: typing filters; ↑ ↓ select, ⏎ switches branch, Esc closes.
    /// `None` if not ours (e.g. a ⌘ shortcut): the menu closes and the key continues normally.
    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Option<Intent> {
        let ctrl = |c: &str| mods.control_key() && ev.key_without_modifiers().as_ref() == Key::Character(c);
        let page = self.shown.max(1) as i32;
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Some(Intent::Close),
            Key::Named(NamedKey::Enter) => return Some(self.pick(self.selected)),
            Key::Named(NamedKey::ArrowUp) => self.move_by(-1),
            Key::Named(NamedKey::ArrowDown) => self.move_by(1),
            Key::Named(NamedKey::PageUp) => self.move_by(-page),
            Key::Named(NamedKey::PageDown) => self.move_by(page),
            Key::Named(NamedKey::Home) => self.move_by(-(self.results.len() as i32)),
            Key::Named(NamedKey::End) => self.move_by(self.results.len() as i32),
            Key::Named(NamedKey::Backspace) => {
                if mods.super_key() || mods.alt_key() {
                    self.query.clear();
                } else {
                    self.query.pop();
                }
                self.refilter();
            },
            _ if ctrl("p") => self.move_by(-1),
            _ if ctrl("n") => self.move_by(1),
            _ if ctrl("u") => {
                self.query.clear();
                self.refilter();
            },
            _ if mods.super_key() || mods.control_key() => return None,
            _ => match ev.text.as_deref() {
                Some(s) if !s.is_empty() && !s.chars().any(char::is_control) => self.type_text(s),
                _ => return Some(Intent::None),
            },
        }
        Some(Intent::Redraw)
    }

    /// Adds typed, composed, or pasted text to the filter.
    pub fn type_text(&mut self, text: &str) {
        self.query.push_str(text);
        self.refilter();
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.rect.contains(x, y)
    }

    fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        self.rows.iter().find(|(_, r)| r.contains(x, y)).map(|(p, _)| *p)
    }

    /// Click: on a branch, switches to it; elsewhere in the menu, no-op; outside, closes it.
    pub fn press(&mut self, x: f32, y: f32) -> Intent {
        if !self.contains(x, y) {
            return Intent::Close;
        }
        self.row_at(x, y).map_or(Intent::None, |p| self.pick(p))
    }

    /// Mouse hover: returns whether to repaint and whether the pointer is over a branch.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (bool, bool) {
        let row = self.row_at(x, y);
        let changed = row != self.hover;
        self.hover = row;
        (changed, row.is_some())
    }

    /// Wheel scroll over the menu, in rows (positive: upward). True if the position changed.
    pub fn scroll(&mut self, rows: f32) -> bool {
        self.wheel += rows;
        let n = self.wheel.trunc() as i32;
        self.wheel -= n as f32;
        let max = self.results.len().saturating_sub(self.shown) as i32;
        let top = (self.top as i32 - n).clamp(0, max) as usize;
        let moved = top != self.top;
        self.top = top;
        moved
    }

    // ───────────────────────── Drawing ─────────────────────────

    /// Draws the menu anchored to the chip (below if it fits, otherwise above) within `area`.
    /// `pane` is the current rect of the chip's pane.
    pub fn draw(&mut self, ctx: &mut Ctx, pane: Rect, area: Rect) {
        let theme = ctx.theme;
        let anchor = Rect::new(pane.x + self.anchor.x, pane.y + self.anchor.y, self.anchor.w, self.anchor.h);
        let (u, s) = (ctx.fonts.cell(font::UI).h, ctx.scale);
        let line = (s * 0.5).round().max(1.0);
        let bg = Color([theme.bg.0[0], theme.bg.0[1], theme.bg.0[2], 1.0]);
        let row_h = (u * 1.75).round();
        let pad = (u * 0.35).round();
        let field_h = (u * 2.3).round();
        let icon = (u * 0.95).round();
        let (ip, igap) = ((u * 0.55).round(), (u * 0.5).round());
        let check = (u * 0.8).round();
        let ago = |b: &Branch| b.when.map(|w| crate::history::ago(self.now, w)).unwrap_or_default();

        // Width: longest branch name and its age (measuring the first entries, which are visible).
        let measure = self.results.iter().take(200).map(|&i| &self.branches[i]);
        let (name_w, when_w) = measure.fold((0.0f32, 0.0f32), |(n, w), b| {
            (n.max(ctx.text_width_in(&b.name, font::UI)), w.max(ctx.text_width_in(&ago(b), font::UI)))
        });
        let field_w = ctx.text_width_in(t(S::BranchSearch), font::UI) + 2.0 * icon;
        let inner = (icon + igap + name_w + u * 2.0 + when_w + igap + check).max(field_w);
        let w = (2.0 * (pad + ip) + inner).clamp(u * 18.0, (u * 36.0).min(area.w - u)).ceil();

        // Rows: as many as fit below the chip, or above if more fit there.
        let chrome = field_h + line + 2.0 * pad;
        let gap = (u * 0.4).round();
        let wanted = self.results.len().clamp(1, MAX_ROWS);
        let below = area.y + area.h - (anchor.y + anchor.h + gap);
        let above = anchor.y - gap - area.y;
        let fit = |space: f32| (((space - chrome) / row_h).floor().max(0.0) as usize).min(wanted);
        let (down, n) = if fit(below) == wanted {
            (true, wanted)
        } else if fit(above) == wanted {
            (false, wanted)
        } else if fit(below) >= fit(above) {
            (true, fit(below).max(1))
        } else {
            (false, fit(above).max(1))
        };
        self.shown = n;
        self.top = self.top.min(self.results.len().saturating_sub(n));
        let h = chrome + n as f32 * row_h;
        let x = anchor.x.clamp(area.x + u * 0.5, (area.x + area.w - u * 0.5 - w).max(area.x)).round();
        let y = if down { anchor.y + anchor.h + gap } else { anchor.y - gap - h };
        let r = Rect::new(x, y.clamp(area.y, (area.y + area.h - h).max(area.y)).round(), w, h);
        self.rect = r;

        // Shadow, border, and background, matching the start screen menus.
        let radius = (u * 0.6).round();
        let shadow = Rect::new(r.x - line, r.y + (2.0 * s).round() - line, r.w + 2.0 * line, r.h + 2.0 * line);
        ctx.rounded(L_TOP, shadow, radius + line, Color([0.0, 0.0, 0.0, if theme.dark { 0.35 } else { 0.12 }]));
        ctx.rounded(L_TOP, r, radius, bg.mix(theme.fg, if theme.dark { 0.16 } else { 0.18 }));
        let fill = if theme.dark { bg.mix(theme.fg, 0.07) } else { bg };
        ctx.rounded(L_TOP, Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line), radius - line, fill);

        // Search field: magnifying glass, typed query (or placeholder), and caret; count on the right.
        let left = r.x + pad + ip;
        let ty = (r.y + (field_h - u) / 2.0).round();
        let px = (icon * 0.85).round();
        if let Some(g) = ctx.renderer.icon(Icon::Search, px as u32) {
            ctx.frame.glyph(
                L_TOP,
                &g,
                left + ((icon - px) / 2.0).round(),
                (r.y + (field_h - px) / 2.0).round(),
                theme.muted,
            );
        }
        let tx = left + icon + igap;
        let count = if self.query.is_empty() {
            String::new()
        } else {
            tf(S::HistCount, &[&self.results.len(), &self.branches.len()])
        };
        let count_w = ctx.text_width_in(&count, font::UI);
        let right = r.x + r.w - pad - ip;
        ctx.text(L_TOP, (right - count_w).round(), ty, &count, theme.muted, font::UI);
        let room = (right - count_w - u - tx).max(u);
        let caret_w = (1.5 * s).round().max(1.0);
        // With nothing typed, place the caret just before the placeholder text (not over it).
        let caret_x = if self.query.is_empty() {
            ctx.text(L_TOP, tx, ty, &ctx.fit(t(S::BranchSearch), room, font::UI), theme.muted, font::UI);
            tx - caret_w - (s * 1.5).round()
        } else {
            ctx.text(L_TOP, tx, ty, &ctx.fit_tail(&self.query, room, font::UI), theme.fg, font::UI) + s
        };
        ctx.frame.rect(L_TOP, caret_x.round(), ty, caret_w, u, theme.accent);
        let sep_y = r.y + field_h;
        ctx.frame.rect(L_TOP, r.x + line, sep_y, r.w - 2.0 * line, line, theme.border);

        // Branch list.
        let list_y = sep_y + line + pad;
        self.rows.clear();
        if self.results.is_empty() {
            let msg = match (&self.error, self.query.is_empty()) {
                (Some(e), _) => e.clone(),
                (None, true) => t(S::BranchNone).to_string(),
                (None, false) => tf(S::BranchNoMatch, &[&self.query]),
            };
            let msg = ctx.fit(&msg, r.w - 2.0 * (pad + ip), font::UI);
            ctx.text(L_TOP, left, (list_y + (row_h - u) / 2.0).round(), &msg, theme.muted, font::UI);
        }
        let end = (self.top + n).min(self.results.len());
        for (i, pos) in (self.top..end).enumerate() {
            let b = &self.branches[self.results[pos]];
            let row = Rect::new(r.x + pad, list_y + i as f32 * row_h, r.w - 2.0 * pad, row_h);
            self.rows.push((pos, row));
            let rr = (u * 0.4).round();
            if pos == self.selected {
                ctx.rounded(L_TOP, row, rr, theme.fg.alpha(0.09));
            } else if self.hover == Some(pos) {
                ctx.rounded(L_TOP, row, rr, theme.fg.alpha(0.05));
            }
            let ty = (row.y + (row_h - u) / 2.0).round();
            let ic = if b.remote > 0 { Icon::Globe } else { Icon::Branch };
            if let Some(g) = ctx.renderer.icon(ic, px as u32) {
                let ink = if b.current { theme.ansi[2] } else { theme.muted };
                ctx.frame.glyph(
                    L_TOP,
                    &g,
                    left + ((icon - px) / 2.0).round(),
                    (row.y + (row_h - px) / 2.0).round(),
                    ink,
                );
            }
            // On the right, the current-branch checkmark and, before it, the last-commit age.
            let cx = row.x + row.w - ip - check;
            if b.current {
                if let Some(g) = ctx.renderer.icon(Icon::Check, check as u32) {
                    ctx.frame.glyph(L_TOP, &g, cx, (row.y + (row_h - check) / 2.0).round(), theme.fg);
                }
            }
            let when = ago(b);
            let ww = ctx.text_width_in(&when, font::UI);
            let wx = (cx - igap - ww).round();
            ctx.text(L_TOP, wx, ty, &when, theme.muted, font::UI);
            // Branch name; remote prefix dimmed in front.
            let mut nx = tx;
            let mut room = wx - u - nx;
            let (prefix, rest) = b.name.split_at(b.remote);
            if !prefix.is_empty() && ctx.text_width_in(prefix, font::UI) < room * 0.5 {
                let after = ctx.text(L_TOP, nx, ty, prefix, theme.muted, font::UI);
                room -= after - nx;
                nx = after;
            }
            let shown = if nx > tx { rest } else { b.name.as_str() };
            ctx.text(L_TOP, nx, ty, &ctx.fit(shown, room.max(u), font::UI), theme.fg, font::UI);
        }

        // Scrollbar, if not all rows fit.
        let total = self.results.len();
        if total > n {
            let track = n as f32 * row_h;
            let th = (track * n as f32 / total as f32).max(16.0 * s).min(track);
            let y = list_y + (track - th) * self.top as f32 / (total - n) as f32;
            let bw = (3.0 * s).round();
            let bx = (r.x + r.w - line - (pad + bw) / 2.0).round();
            ctx.rounded(L_TOP, Rect::new(bx, y.round(), bw, th.round()), bw / 2.0, theme.fg.alpha(0.25));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(name: &str, remote: usize, current: bool, when: u64) -> Branch {
        Branch { name: name.into(), remote, current, when: Some(when) }
    }

    #[test]
    fn current_first_then_local_then_remote_only() {
        let out = " \trefs/heads/feat\t300\t\n\
                   *\trefs/heads/main\t200\t\n\
                   \x20\trefs/remotes/origin/HEAD\t200\trefs/remotes/origin/main\n\
                   \x20\trefs/remotes/origin/main\t200\t\n\
                   \x20\trefs/remotes/origin/fix\t100\t\n\
                   \x20\trefs/heads/old\t50\t\n";
        assert_eq!(
            parse(out),
            [b("main", 0, true, 200), b("feat", 0, false, 300), b("old", 0, false, 50), b("origin/fix", 7, false, 100)]
        );
    }

    #[test]
    fn commands() {
        let switch_command = |branch: &Branch| switch_command(branch, "bash");
        assert_eq!(switch_command(&b("main", 0, true, 0)), None);
        assert_eq!(switch_command(&b("feat/x", 0, false, 0)).as_deref(), Some("git switch feat/x"));
        assert_eq!(switch_command(&b("origin/fix", 7, false, 0)).as_deref(), Some("git switch --track origin/fix"));
        assert_eq!(switch_command(&b("a'b$c", 0, false, 0)).as_deref(), Some("git switch 'a'\\''b$c'"));
    }

    #[test]
    fn filters_and_keeps_the_selection_visible() {
        let branches: Vec<Branch> = (0..30).map(|i| b(&format!("feature-{i}"), 0, i == 0, 0)).collect();
        // Branches arrive while the menu is already open: clears the error, keeps the query.
        let mut m = BranchMenu::new(1, 1, Rect::default(), Err("…".into()));
        assert!(m.results.is_empty());
        m.query = "zzz".into();
        m.fill(Ok(branches.clone()));
        assert!(m.error.is_none() && m.query == "zzz" && m.results.is_empty());
        let mut m = BranchMenu::new(1, 1, Rect::default(), Ok(branches));
        assert_eq!(m.results.len(), 30);
        m.type_text("ture-2");
        assert!(m.results.len() >= 10);
        assert_eq!(m.branches[m.results[0]].name, "feature-2");
        m.query.clear();
        m.refilter();
        m.shown = 10;
        m.move_by(15);
        assert_eq!((m.selected, m.top), (15, 6));
        m.move_by(-100);
        assert_eq!((m.selected, m.top), (0, 0));
        assert_eq!(m.pick(0), Intent::Close);
        assert_eq!(m.pick(1), Intent::Switch(m.branches[1].clone()));
    }
}
