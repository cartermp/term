//! Renderer-independent overlay model and the builders for transient UI:
//! command palette, context menu, toasts, hint badges, drop hints, bell flash
//! and progress bars. Builders only emit rectangles and text in physical
//! pixels, so layout and clamping can be unit tested without a GPU.
use crate::layout::Rect;
use crate::renderer::rgb_f;
use crate::semantic::{Progress, ProgressKind};
use unicode_width::UnicodeWidthChar;

pub const PANEL_BG: [f32; 4] = [0.125, 0.127, 0.140, 0.98];
pub const PANEL_BORDER: [f32; 4] = [0.30, 0.31, 0.35, 1.0];
pub const TEXT: [f32; 4] = [0.88, 0.88, 0.90, 1.0];
pub const TEXT_DIM: [f32; 4] = [0.52, 0.53, 0.57, 1.0];
pub const ACCENT: [f32; 4] = [0.51, 0.67, 1.0, 1.0];
pub const SELECTED_BG: [f32; 4] = [0.20, 0.25, 0.36, 1.0];
pub const SHADOW: [f32; 4] = [0.0, 0.0, 0.0, 0.35];

/// Cell size and surface size of the window an overlay is built for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub cell_w: f32,
    pub cell_h: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: [f32; 4],
}

/// Text laid out on the terminal's cell grid starting at pixel (x, y).
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayText {
    pub x: f32,
    pub y: f32,
    pub text: String,
    pub color: [f32; 4],
}

/// Drawn after the panes: `under` rectangles, then `text`, then `over`
/// rectangles (carets, underlines).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overlay {
    pub under: Vec<OverlayRect>,
    pub text: Vec<OverlayText>,
    pub over: Vec<OverlayRect>,
}

impl Overlay {
    pub fn is_empty(&self) -> bool {
        self.under.is_empty() && self.text.is_empty() && self.over.is_empty()
    }

    pub fn fill(&mut self, rect: Rect, color: [f32; 4]) {
        if rect.w > 0.0 && rect.h > 0.0 {
            self.under.push(OverlayRect {
                x: rect.x,
                y: rect.y,
                w: rect.w,
                h: rect.h,
                color,
            });
        }
    }

    pub fn fill_over(&mut self, rect: Rect, color: [f32; 4]) {
        if rect.w > 0.0 && rect.h > 0.0 {
            self.over.push(OverlayRect {
                x: rect.x,
                y: rect.y,
                w: rect.w,
                h: rect.h,
                color,
            });
        }
    }

    pub fn text(&mut self, x: f32, y: f32, text: impl Into<String>, color: [f32; 4]) {
        let text = text.into();
        if !text.is_empty() {
            self.text.push(OverlayText { x, y, text, color });
        }
    }

    fn border(&mut self, rect: Rect, color: [f32; 4]) {
        let t = 1.0;
        self.fill(Rect::new(rect.x, rect.y, rect.w, t), color);
        self.fill(Rect::new(rect.x, rect.y + rect.h - t, rect.w, t), color);
        self.fill(Rect::new(rect.x, rect.y, t, rect.h), color);
        self.fill(Rect::new(rect.x + rect.w - t, rect.y, t, rect.h), color);
    }

    /// A bordered panel with a soft shadow.
    pub fn panel(&mut self, rect: Rect) {
        self.fill(
            Rect::new(rect.x + 3.0, rect.y + 4.0, rect.w, rect.h),
            SHADOW,
        );
        self.fill(rect, PANEL_BG);
        self.border(rect, PANEL_BORDER);
    }
}

pub fn text_cols(text: &str) -> usize {
    text.chars()
        .map(|c| UnicodeWidthChar::width(c).unwrap_or(0))
        .sum()
}

/// Truncate to `max_cols` terminal columns, ending with `…` when cut.
pub fn fit_text(text: &str, max_cols: usize) -> String {
    if text_cols(text) <= max_cols {
        return text.to_string();
    }
    if max_cols == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let width = UnicodeWidthChar::width(c).unwrap_or(0);
        if used + width + 1 > max_cols {
            break;
        }
        out.push(c);
        used += width;
    }
    out.push('…');
    out
}

/// Move `rect` so it lies inside a `width`×`height` surface (keeping `margin`).
pub fn clamp_into(rect: Rect, width: f32, height: f32, margin: f32) -> Rect {
    let x = rect.x.min(width - rect.w - margin).max(margin);
    let y = rect.y.min(height - rect.h - margin).max(margin);
    Rect::new(x, y, rect.w, rect.h)
}

/// One selectable row of a palette or menu.
#[derive(Clone, Copy, Debug)]
pub struct RowView<'a> {
    pub label: &'a str,
    pub detail: &'a str,
    pub matches: &'a [usize],
    pub selected: bool,
    pub enabled: bool,
    pub separator_before: bool,
}

/// Where a built list landed, so pointer events can be mapped back to rows.
#[derive(Clone, Debug, PartialEq)]
pub struct ListGeometry {
    pub panel: Rect,
    pub rows: Vec<Rect>,
}

impl ListGeometry {
    pub fn row_at(&self, x: f64, y: f64) -> Option<usize> {
        self.rows.iter().position(|row| row.contains(x, y))
    }
}

const PAD: f32 = 8.0;

fn draw_rows(
    overlay: &mut Overlay,
    m: &Metrics,
    panel: Rect,
    mut y: f32,
    rows: &[RowView<'_>],
    hidden_above: usize,
    hidden_below: usize,
) -> Vec<Rect> {
    let inner_cols = ((panel.w - 2.0 * PAD) / m.cell_w).floor() as usize;
    let mut rects = Vec::with_capacity(rows.len());
    if hidden_above > 0 {
        overlay.text(panel.x + PAD, y, format!("↑ {hidden_above} more"), TEXT_DIM);
        y += m.cell_h;
    }
    for row in rows {
        if row.separator_before {
            overlay.fill(
                Rect::new(panel.x + PAD, y + 2.0, panel.w - 2.0 * PAD, 1.0),
                PANEL_BORDER,
            );
            y += 5.0;
        }
        let rect = Rect::new(panel.x + 2.0, y, panel.w - 4.0, m.cell_h);
        if row.selected {
            overlay.fill(rect, SELECTED_BG);
        }
        let detail_cols = text_cols(row.detail);
        let label_room = inner_cols.saturating_sub(detail_cols + usize::from(detail_cols > 0) * 2);
        let base = if row.enabled { TEXT } else { TEXT_DIM };
        let label = fit_text(row.label, label_room);
        let mut x = panel.x + PAD;
        for (index, c) in label.chars().enumerate() {
            let color = if row.matches.contains(&index) && row.enabled {
                ACCENT
            } else {
                base
            };
            overlay.text(x, y, c.to_string(), color);
            x += UnicodeWidthChar::width(c).unwrap_or(0) as f32 * m.cell_w;
        }
        if detail_cols > 0 {
            let dx = panel.x + panel.w - PAD - detail_cols as f32 * m.cell_w;
            overlay.text(dx, y, row.detail, TEXT_DIM);
        }
        rects.push(rect);
        y += m.cell_h;
    }
    if hidden_below > 0 {
        overlay.text(panel.x + PAD, y, format!("↓ {hidden_below} more"), TEXT_DIM);
    }
    rects
}

fn list_height(m: &Metrics, rows: &[RowView<'_>], hidden_above: usize, hidden_below: usize) -> f32 {
    let separators = rows.iter().filter(|row| row.separator_before).count() as f32 * 5.0;
    let notes = usize::from(hidden_above > 0) + usize::from(hidden_below > 0);
    (rows.len() + notes) as f32 * m.cell_h + separators
}

/// Centered command-palette style picker with an input line.
#[allow(clippy::too_many_arguments)]
pub fn draw_picker(
    overlay: &mut Overlay,
    m: &Metrics,
    title: &str,
    query: &str,
    placeholder: &str,
    rows: &[RowView<'_>],
    hidden_above: usize,
    hidden_below: usize,
) -> ListGeometry {
    let max_cols = ((m.width - 4.0 * PAD) / m.cell_w).floor().max(20.0);
    let cols = max_cols.min(76.0);
    let width = cols * m.cell_w + 2.0 * PAD;
    let body = if rows.is_empty() {
        m.cell_h
    } else {
        list_height(m, rows, hidden_above, hidden_below)
    };
    let height = m.cell_h * 2.0 + body + 3.0 * PAD;
    let x = ((m.width - width) / 2.0).max(0.0);
    let y = (m.height * 0.12).max(m.cell_h * 2.0);
    let panel = clamp_into(Rect::new(x, y, width, height), m.width, m.height, 4.0);
    overlay.panel(panel);

    let mut ty = panel.y + PAD;
    overlay.text(panel.x + PAD, ty, title, TEXT_DIM);
    ty += m.cell_h;
    let inner_cols = ((panel.w - 2.0 * PAD) / m.cell_w).floor() as usize;
    let shown = if query.is_empty() {
        overlay.text(
            panel.x + PAD,
            ty,
            fit_text(placeholder, inner_cols),
            TEXT_DIM,
        );
        0
    } else {
        let tail: String = {
            let chars: Vec<char> = query.chars().collect();
            let keep = inner_cols.saturating_sub(2).max(1);
            chars[chars.len().saturating_sub(keep)..].iter().collect()
        };
        overlay.text(panel.x + PAD, ty, tail.clone(), TEXT);
        text_cols(&tail)
    };
    overlay.fill_over(
        Rect::new(
            panel.x + PAD + shown as f32 * m.cell_w,
            ty + 1.0,
            2.0,
            m.cell_h - 2.0,
        ),
        ACCENT,
    );
    ty += m.cell_h + PAD * 0.5;
    overlay.fill(
        Rect::new(panel.x + 2.0, ty - PAD * 0.25, panel.w - 4.0, 1.0),
        PANEL_BORDER,
    );
    let rects = if rows.is_empty() {
        overlay.text(panel.x + PAD, ty, "No matches", TEXT_DIM);
        Vec::new()
    } else {
        draw_rows(overlay, m, panel, ty, rows, hidden_above, hidden_below)
    };
    ListGeometry { panel, rows: rects }
}

/// Context menu anchored at a pointer position.
pub fn draw_menu(
    overlay: &mut Overlay,
    m: &Metrics,
    anchor: (f32, f32),
    rows: &[RowView<'_>],
) -> ListGeometry {
    let widest = rows
        .iter()
        .map(|row| {
            let detail = text_cols(row.detail);
            text_cols(row.label) + detail + if detail > 0 { 4 } else { 0 }
        })
        .max()
        .unwrap_or(10)
        .max(16);
    let width = widest as f32 * m.cell_w + 2.0 * PAD;
    let height = list_height(m, rows, 0, 0) + PAD;
    let panel = clamp_into(
        Rect::new(anchor.0, anchor.1, width, height),
        m.width,
        m.height,
        4.0,
    );
    overlay.panel(panel);
    let rects = draw_rows(overlay, m, panel, panel.y + PAD * 0.5, rows, 0, 0);
    ListGeometry { panel, rows: rects }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

/// Stack toasts bottom-center, newest at the bottom and clear of the status line.
pub fn draw_toasts(overlay: &mut Overlay, m: &Metrics, toasts: &[(&str, Tone)]) {
    let mut y = m.height - 2.6 * m.cell_h;
    for (text, tone) in toasts.iter().rev() {
        let max_cols = ((m.width - 6.0 * PAD) / m.cell_w).floor().max(8.0) as usize;
        let text = fit_text(text, max_cols);
        let width = text_cols(&text) as f32 * m.cell_w + 3.0 * PAD;
        let rect = Rect::new(
            (m.width - width) / 2.0,
            y - 0.4 * m.cell_h,
            width,
            m.cell_h * 1.8,
        );
        let accent = match tone {
            Tone::Info => ACCENT,
            Tone::Success => rgb_f(0x5a, 0xf7, 0x8e),
            Tone::Warning => rgb_f(0xf0, 0xc6, 0x74),
            Tone::Error => rgb_f(0xe0, 0x52, 0x52),
        };
        overlay.panel(rect);
        overlay.fill(Rect::new(rect.x, rect.y, 3.0, rect.h), accent);
        overlay.text(
            rect.x + 1.5 * PAD,
            rect.y + (rect.h - m.cell_h) / 2.0,
            text,
            TEXT,
        );
        y -= m.cell_h * 2.2;
    }
}

/// A one-line status strip along the bottom of a pane (link under the pointer).
pub fn draw_status_line(overlay: &mut Overlay, m: &Metrics, pane: Rect, text: &str) {
    if pane.w < m.cell_w * 8.0 || pane.h < m.cell_h * 2.0 {
        return;
    }
    let max_cols = ((pane.w - 2.0 * PAD) / m.cell_w).floor() as usize;
    let text = fit_text(text, max_cols.min(100));
    let width = text_cols(&text) as f32 * m.cell_w + 2.0 * PAD;
    let rect = Rect::new(
        pane.x,
        pane.y + pane.h - m.cell_h - 2.0,
        width,
        m.cell_h + 2.0,
    );
    overlay.fill(rect, PANEL_BG);
    overlay.fill(Rect::new(rect.x, rect.y, rect.w, 1.0), PANEL_BORDER);
    overlay.text(rect.x + PAD, rect.y + 1.0, text, TEXT);
}

/// A labelled match in quick-select mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HintBadge {
    pub row: usize,
    pub col0: usize,
    pub col1: usize,
    pub label: String,
    /// How many leading label characters the user already typed.
    pub typed: usize,
}

pub fn draw_hint_badges(overlay: &mut Overlay, m: &Metrics, pane: Rect, badges: &[HintBadge]) {
    let amber = rgb_f(0xf0, 0xc6, 0x74);
    for badge in badges {
        let y = pane.y + badge.row as f32 * m.cell_h;
        let x = pane.x + badge.col0 as f32 * m.cell_w;
        let w = (badge.col1.saturating_sub(badge.col0)).max(1) as f32 * m.cell_w;
        overlay.fill(
            Rect::new(x, y, w, m.cell_h),
            [amber[0], amber[1], amber[2], 0.28],
        );
        let label_w = badge.label.chars().count() as f32 * m.cell_w;
        overlay.fill(Rect::new(x, y, label_w, m.cell_h), amber);
        for (index, c) in badge.label.chars().enumerate() {
            let color = if index < badge.typed {
                rgb_f(0x80, 0x6a, 0x30)
            } else {
                rgb_f(0x1a, 0x1a, 0x1a)
            };
            overlay.text(x + index as f32 * m.cell_w, y, c.to_string(), color);
        }
    }
}

/// Dim the whole window and announce a drag-and-drop target.
pub fn draw_drop_hint(overlay: &mut Overlay, m: &Metrics, count: usize) {
    overlay.fill(
        Rect::new(0.0, 0.0, m.width, m.height),
        [0.0, 0.0, 0.0, 0.45],
    );
    let text = if count == 1 {
        "Drop to paste file path".to_string()
    } else {
        format!("Drop to paste {count} file paths")
    };
    let width = text_cols(&text) as f32 * m.cell_w + 4.0 * PAD;
    let rect = Rect::new(
        (m.width - width) / 2.0,
        (m.height - m.cell_h * 2.5) / 2.0,
        width,
        m.cell_h * 2.5,
    );
    overlay.panel(rect);
    overlay.text(rect.x + 2.0 * PAD, rect.y + m.cell_h * 0.75, text, TEXT);
}

/// A thin bar along `bar.y`, filled according to `progress` (indeterminate
/// progress shows a segment that travels with `phase` in 0..1).
pub fn draw_progress(overlay: &mut Overlay, bar: Rect, progress: Progress, phase: f32) {
    let color = match progress.kind {
        ProgressKind::Normal | ProgressKind::Indeterminate => ACCENT,
        ProgressKind::Warning => rgb_f(0xf0, 0xc6, 0x74),
        ProgressKind::Error => rgb_f(0xe0, 0x52, 0x52),
    };
    overlay.fill(bar, [color[0], color[1], color[2], 0.18]);
    if progress.kind == ProgressKind::Indeterminate {
        let segment = bar.w * 0.25;
        let travel = bar.w + segment;
        let start = bar.x + phase.rem_euclid(1.0) * travel - segment;
        let x0 = start.max(bar.x);
        let x1 = (start + segment).min(bar.x + bar.w);
        overlay.fill(Rect::new(x0, bar.y, x1 - x0, bar.h), color);
    } else {
        let width = bar.w * f32::from(progress.percent.min(100)) / 100.0;
        overlay.fill(Rect::new(bar.x, bar.y, width, bar.h), color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Metrics = Metrics {
        cell_w: 8.0,
        cell_h: 16.0,
        width: 800.0,
        height: 600.0,
    };

    fn rows<'a>(labels: &[&'a str]) -> Vec<RowView<'a>> {
        labels
            .iter()
            .enumerate()
            .map(|(i, label)| RowView {
                label,
                detail: if i == 0 { "⌘T" } else { "" },
                matches: &[],
                selected: i == 0,
                enabled: true,
                separator_before: false,
            })
            .collect()
    }

    fn inside(rect: &OverlayRect, w: f32, h: f32) -> bool {
        rect.x >= -0.01
            && rect.y >= -0.01
            && rect.x + rect.w <= w + 0.01
            && rect.y + rect.h <= h + 0.01
    }

    #[test]
    fn fit_text_counts_columns_and_ends_with_an_ellipsis() {
        assert_eq!(fit_text("hello", 10), "hello");
        assert_eq!(fit_text("hello world", 6), "hello…");
        assert_eq!(fit_text("日本語テキスト", 7), "日本語…");
        assert_eq!(fit_text("x", 0), "");
        assert_eq!(text_cols("日本a"), 5);
    }

    #[test]
    fn clamp_into_keeps_rects_on_screen() {
        let clamped = clamp_into(Rect::new(790.0, 590.0, 100.0, 50.0), 800.0, 600.0, 4.0);
        assert_eq!((clamped.x, clamped.y), (696.0, 546.0));
        let clamped = clamp_into(Rect::new(-10.0, -5.0, 100.0, 50.0), 800.0, 600.0, 4.0);
        assert_eq!((clamped.x, clamped.y), (4.0, 4.0));
    }

    #[test]
    fn picker_is_centered_inside_the_window_and_reports_row_rects() {
        let mut overlay = Overlay::default();
        let list = rows(&["New Tab", "Split Right", "Close Pane"]);
        let geometry = draw_picker(
            &mut overlay,
            &M,
            "Commands",
            "sp",
            "Type a command",
            &list,
            0,
            0,
        );
        assert_eq!(geometry.rows.len(), 3);
        assert!((geometry.panel.x + geometry.panel.w / 2.0 - 400.0).abs() < 1.0);
        for rect in &overlay.under {
            assert!(inside(rect, M.width, M.height), "{rect:?}");
        }
        let second = geometry.rows[1];
        assert_eq!(
            geometry.row_at(second.x as f64 + 5.0, second.y as f64 + 3.0),
            Some(1)
        );
        assert_eq!(geometry.row_at(1.0, 1.0), None);
        assert!(overlay.text.iter().any(|t| t.text == "Commands"));
        assert!(overlay.text.iter().any(|t| t.text == "⌘T"));
        assert!(!overlay.over.is_empty(), "caret is drawn");
    }

    #[test]
    fn empty_results_show_a_message_and_tiny_windows_still_fit() {
        let mut overlay = Overlay::default();
        let geometry = draw_picker(&mut overlay, &M, "Commands", "zzz", "", &[], 0, 0);
        assert!(geometry.rows.is_empty());
        assert!(overlay.text.iter().any(|t| t.text == "No matches"));
        let tiny = Metrics {
            width: 200.0,
            height: 150.0,
            ..M
        };
        let mut overlay = Overlay::default();
        let list = rows(&["A very long command title that cannot possibly fit in a narrow window"]);
        draw_picker(&mut overlay, &tiny, "T", "", "p", &list, 2, 3);
        assert!(overlay.text.iter().any(|t| t.text.starts_with("↑ 2")));
        assert!(overlay.text.iter().any(|t| t.text.starts_with("↓ 3")));
    }

    #[test]
    fn matched_characters_are_highlighted_individually() {
        let mut overlay = Overlay::default();
        let row = RowView {
            label: "Split",
            detail: "",
            matches: &[0, 2],
            selected: false,
            enabled: true,
            separator_before: false,
        };
        draw_picker(&mut overlay, &M, "T", "sl", "", &[row], 0, 0);
        let accent: Vec<_> = overlay
            .text
            .iter()
            .filter(|t| t.color == ACCENT)
            .map(|t| t.text.as_str())
            .collect();
        assert_eq!(accent, vec!["S", "l"]);
    }

    #[test]
    fn menu_is_clamped_to_the_window_and_separators_take_space() {
        let mut overlay = Overlay::default();
        let mut list = rows(&["Copy", "Paste", "Select All"]);
        list[2].separator_before = true;
        let geometry = draw_menu(&mut overlay, &M, (790.0, 595.0), &list);
        assert!(geometry.panel.x + geometry.panel.w <= M.width);
        assert!(geometry.panel.y + geometry.panel.h <= M.height);
        assert!(geometry.rows[2].y - geometry.rows[1].y > M.cell_h);
    }

    #[test]
    fn toasts_stack_upwards_from_the_bottom() {
        let mut overlay = Overlay::default();
        draw_toasts(
            &mut overlay,
            &M,
            &[("old", Tone::Info), ("new", Tone::Error)],
        );
        let old = overlay.text.iter().find(|t| t.text == "old").unwrap();
        let new = overlay.text.iter().find(|t| t.text == "new").unwrap();
        assert!(old.y < new.y);
        assert!(new.y < M.height);
    }

    #[test]
    fn status_line_hugs_the_pane_bottom_and_skips_tiny_panes() {
        let pane = Rect::new(100.0, 50.0, 400.0, 300.0);
        let mut overlay = Overlay::default();
        draw_status_line(&mut overlay, &M, pane, "https://example.com");
        let strip = overlay.under[0];
        assert_eq!(strip.x, 100.0);
        assert!((strip.y + strip.h - 350.0).abs() < 0.01 + 2.0);
        let mut overlay = Overlay::default();
        draw_status_line(&mut overlay, &M, Rect::new(0.0, 0.0, 30.0, 20.0), "x");
        assert!(overlay.is_empty());
    }

    #[test]
    fn hint_badges_label_their_matches() {
        let mut overlay = Overlay::default();
        let badges = [HintBadge {
            row: 2,
            col0: 4,
            col1: 12,
            label: "as".into(),
            typed: 1,
        }];
        draw_hint_badges(
            &mut overlay,
            &M,
            Rect::new(10.0, 20.0, 400.0, 300.0),
            &badges,
        );
        assert_eq!(overlay.text.len(), 2);
        assert_eq!(overlay.text[0].x, 10.0 + 4.0 * 8.0);
        assert_eq!(overlay.text[0].y, 20.0 + 2.0 * 16.0);
        assert_ne!(
            overlay.text[0].color, overlay.text[1].color,
            "typed prefix is dimmed"
        );
    }

    #[test]
    fn progress_bars_fill_proportionally_and_indeterminate_travels() {
        let bar = Rect::new(0.0, 10.0, 200.0, 2.0);
        let mut overlay = Overlay::default();
        draw_progress(
            &mut overlay,
            bar,
            Progress {
                kind: ProgressKind::Normal,
                percent: 25,
            },
            0.0,
        );
        assert_eq!(overlay.under[1].w, 50.0);
        let mut overlay = Overlay::default();
        draw_progress(
            &mut overlay,
            bar,
            Progress {
                kind: ProgressKind::Indeterminate,
                percent: 0,
            },
            0.5,
        );
        let segment = overlay.under[1];
        assert!(segment.x >= 0.0 && segment.x + segment.w <= 200.0);
    }

    #[test]
    fn drop_hint_dims_the_window_and_pluralizes() {
        let mut overlay = Overlay::default();
        draw_drop_hint(&mut overlay, &M, 3);
        assert_eq!(overlay.under[0].w, M.width);
        assert!(overlay.text[0].text.contains("3 file paths"));
    }
}
