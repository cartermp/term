//! Text selection in stable grid coordinates: cell/word/line granularity,
//! block (rectangular) mode, shift-extension and multi-click tracking.
//!
//! Rows are "grid rows": 0 is the top of the live screen and scrollback rows
//! are negative, so a selection survives scrolling the viewport.
use std::time::{Duration, Instant};

use crate::renderer::ViewSelection;
use crate::terminal::{Cell, TerminalState};
use crate::textscan;

pub type Pos = (i64, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub start: Pos,
    pub end: Pos,
    /// Rectangular selection (Alt+drag) instead of flowing text.
    pub block: bool,
}

impl Selection {
    pub fn new(start: Pos, end: Pos, block: bool) -> Self {
        Self { start, end, block }
    }

    /// Endpoints in reading order.
    pub fn ordered(self) -> (Pos, Pos) {
        if self.start <= self.end {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }

    /// Shift every row by `-lines` after the screen scrolled up.
    pub fn scrolled(self, lines: i64) -> Self {
        Self {
            start: (self.start.0 - lines, self.start.1),
            end: (self.end.0 - lines, self.end.1),
            block: self.block,
        }
    }

    pub fn top_row(self) -> i64 {
        self.start.0.min(self.end.0)
    }

    /// Viewport-relative form for drawing. `None` when nothing is on screen.
    pub fn to_view(self, viewport_offset: usize, visible_rows: usize) -> Option<ViewSelection> {
        let offset = viewport_offset as i64;
        let (start, end) = self.ordered();
        let (top, bottom) = (start.0 + offset, end.0 + offset);
        if visible_rows == 0 || bottom < 0 || top >= visible_rows as i64 {
            return None;
        }
        let (mut r0, mut c0) = (top.max(0) as usize, start.1);
        let (mut r1, mut c1) = (bottom as usize, end.1);
        if top < 0 {
            c0 = 0;
        }
        if bottom >= visible_rows as i64 {
            r1 = visible_rows - 1;
            c1 = usize::MAX;
        }
        if self.block {
            let (left, right) = (self.start.1.min(self.end.1), self.start.1.max(self.end.1));
            c0 = left;
            c1 = right;
            r0 = r0.min(r1);
        }
        Some(ViewSelection {
            r0,
            c0,
            r1,
            c1,
            block: self.block,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Granularity {
    Cell,
    Word,
    Line,
}

impl Granularity {
    pub fn from_clicks(count: u8) -> Self {
        match count {
            0 | 1 => Granularity::Cell,
            2 => Granularity::Word,
            _ => Granularity::Line,
        }
    }
}

const MULTI_CLICK_WINDOW: Duration = Duration::from_millis(450);

/// Counts rapid clicks on (nearly) the same cell: 1 → 2 → 3 → 1 …
#[derive(Default)]
pub struct ClickTracker {
    last: Option<(Instant, Pos, u8)>,
}

impl ClickTracker {
    pub fn register(&mut self, now: Instant, pos: Pos) -> u8 {
        let count = match self.last {
            Some((at, last, count))
                if now.duration_since(at) <= MULTI_CLICK_WINDOW
                    && last.0 == pos.0
                    && last.1.abs_diff(pos.1) <= 1 =>
            {
                count % 3 + 1
            }
            _ => 1,
        };
        self.last = Some((now, pos, count));
        count
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

fn history_len(state: &TerminalState) -> i64 {
    state.scrollback.len() as i64
}

fn row_cells(state: &TerminalState, grid_row: i64) -> Option<&[Cell]> {
    if grid_row >= state.rows as i64 || grid_row < -history_len(state) {
        return None;
    }
    if grid_row < 0 {
        state
            .scrollback
            .get((history_len(state) + grid_row) as usize)
            .map(Vec::as_slice)
    } else {
        state.grid.get(grid_row as usize).map(Vec::as_slice)
    }
}

pub fn cell_at(state: &TerminalState, grid_row: i64, col: usize) -> Cell {
    row_cells(state, grid_row)
        .and_then(|row| row.get(col))
        .copied()
        .unwrap_or_default()
}

pub fn row_wrapped(state: &TerminalState, grid_row: i64) -> bool {
    if grid_row >= state.rows as i64 || grid_row < -history_len(state) {
        return false;
    }
    if grid_row < 0 {
        state
            .scrollback_wrapped
            .get((history_len(state) + grid_row) as usize)
            .copied()
            .unwrap_or(false)
    } else {
        state
            .grid_wrapped
            .get(grid_row as usize)
            .copied()
            .unwrap_or(false)
    }
}

/// One element per cell of the logical line (`first..=last`), with `'\0'` for
/// the second half of a wide glyph, as `textscan` expects.
fn logical_chars(state: &TerminalState, first: i64, last: i64) -> Vec<char> {
    let mut chars = Vec::with_capacity((last - first + 1) as usize * state.cols);
    for row in first..=last {
        for col in 0..state.cols {
            chars.push(cell_at(state, row, col).c);
        }
    }
    chars
}

/// Word (or, for double-click, smart: URL, path, e-mail…) around `pos`,
/// computed across soft-wrapped rows.
fn word_at(state: &TerminalState, pos: Pos) -> (Pos, Pos) {
    let (row, col) = pos;
    let cols = state.cols.max(1);
    let (first, last) = logical_line(state, row);
    let chars = logical_chars(state, first, last);
    let index = ((row - first) as usize * cols + col.min(cols - 1)).min(chars.len() - 1);
    let (start, end) = textscan::smart_range(&chars, index).unwrap_or((index, index + 1));
    let end = end.max(start + 1) - 1;
    let cell = |i: usize| (first + (i / cols) as i64, i % cols);
    (cell(start), cell(end))
}

/// First and last grid rows of the soft-wrapped logical line containing `row`.
pub fn logical_line(state: &TerminalState, row: i64) -> (i64, i64) {
    let mut first = row;
    while first > -history_len(state) && row_wrapped(state, first - 1) {
        first -= 1;
    }
    let mut last = row;
    while last < state.rows as i64 - 1 && row_wrapped(state, last) {
        last += 1;
    }
    (first, last)
}

/// The unit (cell, word or whole logical line) containing `pos`.
pub fn unit_range(state: &TerminalState, pos: Pos, granularity: Granularity) -> (Pos, Pos) {
    let (row, _) = pos;
    match granularity {
        Granularity::Cell => (pos, pos),
        Granularity::Word => word_at(state, pos),
        Granularity::Line => {
            let (first, last) = logical_line(state, row);
            ((first, 0), (last, state.cols.saturating_sub(1)))
        }
    }
}

/// The selection produced by dragging from `anchor` to `pos`. Word and line
/// granularity snap both ends outward to whole units.
pub fn drag(
    state: &TerminalState,
    anchor: Pos,
    pos: Pos,
    granularity: Granularity,
    block: bool,
) -> Selection {
    if granularity == Granularity::Cell {
        return Selection::new(anchor, pos, block);
    }
    let a = unit_range(state, anchor, granularity);
    let p = unit_range(state, pos, granularity);
    Selection::new(a.0.min(p.0), a.1.max(p.1), false)
}

/// Shift+click: move whichever end is nearer to `pos`.
pub fn extend(selection: Selection, pos: Pos) -> Selection {
    let (start, end) = selection.ordered();
    if pos < start {
        Selection::new(pos, end, selection.block)
    } else if pos > end {
        Selection::new(start, pos, selection.block)
    } else if distance(start, pos) <= distance(end, pos) {
        Selection::new(pos, end, selection.block)
    } else {
        Selection::new(start, pos, selection.block)
    }
}

fn distance(a: Pos, b: Pos) -> u64 {
    a.0.abs_diff(b.0) * 100_000 + a.1.abs_diff(b.1) as u64
}

fn push_row_text(out: &mut String, state: &TerminalState, row: i64, c0: usize, c1: usize) {
    for col in c0..=c1.min(state.cols.saturating_sub(1)) {
        let cell = cell_at(state, row, col);
        if cell.c == '\0' {
            continue;
        }
        out.push(cell.c);
        out.extend(cell.combining_chars().iter().copied());
    }
}

/// The selected text: soft-wrapped rows join, hard breaks become newlines
/// and trailing blanks are trimmed.
pub fn text(state: &TerminalState, selection: &Selection) -> String {
    let (start, end) = selection.ordered();
    let mut out = String::new();
    if selection.block {
        let left = selection.start.1.min(selection.end.1);
        let right = selection.start.1.max(selection.end.1);
        for row in start.0..=end.0 {
            let mut line = String::new();
            push_row_text(&mut line, state, row, left, right);
            if row > start.0 {
                out.push('\n');
            }
            out.push_str(line.trim_end());
        }
        return out;
    }
    for row in start.0..=end.0 {
        let c0 = if row == start.0 { start.1 } else { 0 };
        let c1 = if row == end.0 {
            end.1
        } else {
            state.cols.saturating_sub(1)
        };
        let mut line = String::new();
        push_row_text(&mut line, state, row, c0, c1);
        if row > start.0 && !row_wrapped(state, row - 1) {
            out.push('\n');
        }
        if row < end.0 && row_wrapped(state, row) {
            out.push_str(&line);
        } else {
            out.push_str(line.trim_end());
        }
    }
    out
}

/// Everything in scrollback and on screen as plain text, without the blank
/// rows below the last output.
pub fn scrollback_text(state: &TerminalState) -> String {
    let first = -history_len(state);
    let all = Selection::new(
        (first, 0),
        (state.rows as i64 - 1, state.cols.saturating_sub(1)),
        false,
    );
    let mut out = text(state, &all);
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;

    #[test]
    fn scrollback_export_includes_history_and_drops_trailing_blanks() {
        let mut t = Terminal::new(8, 2);
        t.process(b"one\r\ntwo\r\nthree");
        assert_eq!(scrollback_text(&t.state), "one\ntwo\nthree\n");
    }

    fn term(cols: usize, rows: usize, input: &str) -> Terminal {
        let mut t = Terminal::new(cols, rows);
        t.process(input.as_bytes());
        t
    }

    #[test]
    fn soft_wrapped_rows_join_without_newline() {
        let t = term(4, 3, "abcdef");
        let sel = Selection::new((0, 0), (1, 1), false);
        assert_eq!(text(&t.state, &sel), "abcdef");
    }

    #[test]
    fn hard_breaks_and_trailing_blanks() {
        let t = term(6, 3, "ab\r\ncd");
        let sel = Selection::new((0, 0), (1, 5), false);
        assert_eq!(text(&t.state, &sel), "ab\ncd");
    }

    #[test]
    fn wide_characters_have_no_continuation_blank() {
        let t = term(6, 2, "a界b");
        let sel = Selection::new((0, 0), (0, 3), false);
        assert_eq!(text(&t.state, &sel), "a界b");
    }

    #[test]
    fn reversed_endpoints_read_in_order() {
        let t = term(8, 2, "hello\r\nworld");
        let sel = Selection::new((1, 2), (0, 1), false);
        assert_eq!(text(&t.state, &sel), "ello\nwor");
    }

    #[test]
    fn block_selection_copies_a_rectangle() {
        let t = term(8, 3, "abcdef\r\nghijkl\r\nmnopqr");
        let sel = Selection::new((0, 1), (2, 3), true);
        assert_eq!(text(&t.state, &sel), "bcd\nhij\nnop");
        let backwards = Selection::new((2, 3), (0, 1), true);
        assert_eq!(text(&t.state, &backwards), "bcd\nhij\nnop");
    }

    #[test]
    fn selections_reach_into_scrollback() {
        let mut t = Terminal::new(6, 2);
        t.process(b"one\r\ntwo\r\nthree\r\nfour");
        assert!(t.state.scrollback.len() >= 2);
        let sel = Selection::new((-2, 0), (-1, 5), false);
        assert_eq!(text(&t.state, &sel), "one\ntwo");
    }

    #[test]
    fn double_click_selects_a_word_including_path_characters() {
        let t = term(30, 1, "open ./src/main.rs now");
        let (a, b) = unit_range(&t.state, (0, 9), Granularity::Word);
        assert_eq!((a, b), ((0, 5), (0, 17)));
        let sel = Selection::new(a, b, false);
        assert_eq!(text(&t.state, &sel), "./src/main.rs");
    }

    #[test]
    fn word_selection_drops_trailing_sentence_punctuation() {
        let t = term(30, 1, "see main.rs: it");
        let (a, b) = unit_range(&t.state, (0, 5), Granularity::Word);
        assert_eq!(text(&t.state, &Selection::new(a, b, false)), "main.rs");
    }

    #[test]
    fn word_selection_on_blanks_and_punctuation_groups_runs() {
        let t = term(20, 1, "a   ***  b");
        let (a, b) = unit_range(&t.state, (0, 2), Granularity::Word);
        assert_eq!((a.1, b.1), (1, 3));
        let (a, b) = unit_range(&t.state, (0, 5), Granularity::Word);
        assert_eq!((a.1, b.1), (4, 6));
    }

    #[test]
    fn word_selection_handles_wide_glyphs() {
        let t = term(10, 1, "ab界cd ef");
        let (a, b) = unit_range(&t.state, (0, 3), Granularity::Word);
        assert_eq!(text(&t.state, &Selection::new(a, b, false)), "ab界cd");
    }

    #[test]
    fn triple_click_selects_the_whole_wrapped_logical_line() {
        let t = term(4, 4, "abcdefgh\r\nnext");
        let (a, b) = unit_range(&t.state, (1, 1), Granularity::Line);
        assert_eq!(a, (0, 0));
        assert_eq!(b, (1, 3));
        assert_eq!(text(&t.state, &Selection::new(a, b, false)), "abcdefgh");
    }

    #[test]
    fn word_drag_snaps_both_ends_to_whole_words() {
        let t = term(30, 1, "alpha beta gamma");
        let sel = drag(&t.state, (0, 2), (0, 8), Granularity::Word, false);
        assert_eq!(text(&t.state, &sel), "alpha beta");
        let back = drag(&t.state, (0, 8), (0, 2), Granularity::Word, false);
        assert_eq!(text(&t.state, &back), "alpha beta");
    }

    #[test]
    fn shift_click_moves_the_nearer_end() {
        let sel = Selection::new((0, 2), (0, 10), false);
        assert_eq!(extend(sel, (0, 14)).end, (0, 14));
        assert_eq!(extend(sel, (0, 0)).start, (0, 0));
        assert_eq!(extend(sel, (0, 4)).start, (0, 4));
        assert_eq!(extend(sel, (0, 9)).end, (0, 9));
    }

    #[test]
    fn clicks_count_up_and_wrap_to_one() {
        let mut tracker = ClickTracker::default();
        let t0 = Instant::now();
        assert_eq!(tracker.register(t0, (3, 4)), 1);
        assert_eq!(tracker.register(t0 + Duration::from_millis(100), (3, 4)), 2);
        assert_eq!(tracker.register(t0 + Duration::from_millis(200), (3, 5)), 3);
        assert_eq!(tracker.register(t0 + Duration::from_millis(300), (3, 5)), 1);
    }

    #[test]
    fn slow_or_distant_clicks_restart_the_count() {
        let mut tracker = ClickTracker::default();
        let t0 = Instant::now();
        assert_eq!(tracker.register(t0, (3, 4)), 1);
        assert_eq!(tracker.register(t0 + Duration::from_millis(900), (3, 4)), 1);
        assert_eq!(
            tracker.register(t0 + Duration::from_millis(1000), (4, 4)),
            1
        );
        assert_eq!(
            tracker.register(t0 + Duration::from_millis(1100), (4, 9)),
            1
        );
    }

    #[test]
    fn view_conversion_clips_to_the_viewport() {
        let sel = Selection::new((-3, 4), (1, 2), false);
        let view = sel.to_view(2, 5).unwrap();
        assert_eq!((view.r0, view.c0, view.r1, view.c1), (0, 0, 3, 2));
        assert!(
            Selection::new((-9, 0), (-5, 3), false)
                .to_view(2, 5)
                .is_none()
        );
        assert!(
            Selection::new((8, 0), (9, 3), false)
                .to_view(0, 5)
                .is_none()
        );
        let tall = Selection::new((1, 3), (40, 1), false)
            .to_view(0, 5)
            .unwrap();
        assert_eq!((tall.r0, tall.c0, tall.r1), (1, 3, 4));
        assert!(tall.contains(4, 200));
    }

    #[test]
    fn to_view_handles_a_pane_without_rows() {
        assert!(
            Selection::new((-1, 0), (0, 3), false)
                .to_view(0, 0)
                .is_none()
        );
        assert!(
            Selection::new((0, 0), (0, 3), false)
                .to_view(0, 0)
                .is_none()
        );
    }

    #[test]
    fn block_view_uses_column_extents() {
        let view = Selection::new((0, 6), (2, 2), true).to_view(0, 5).unwrap();
        assert!(view.block);
        assert!(view.contains(1, 3));
        assert!(!view.contains(1, 7));
    }

    #[test]
    fn scrolling_shifts_rows_up() {
        let sel = Selection::new((2, 1), (3, 4), false).scrolled(2);
        assert_eq!((sel.start, sel.end), ((0, 1), (1, 4)));
    }
}
