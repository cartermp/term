//! Per-pane data the renderer draws on top of the cells: prompt gutter marks,
//! search highlights and scrollbar ticks. Pure functions of terminal state.
use crate::renderer::{Highlight, HighlightKind, MarkKind, MarkView, ScrollTick};
use crate::search::Search;
use crate::semantic::MarkState;
use crate::terminal::TerminalState;

pub const FAILURE_RGB: [u8; 3] = [0xe0, 0x52, 0x52];
pub const MATCH_RGB: [u8; 3] = [0xf0, 0xc6, 0x74];
pub const CURRENT_RGB: [u8; 3] = [0xff, 0xff, 0xff];
const MAX_HIGHLIGHTS: usize = 4000;
const MAX_TICKS: usize = 300;

pub fn mark_views(state: &TerminalState, vis_rows: usize) -> Vec<MarkView> {
    state
        .visible_marks(vis_rows)
        .into_iter()
        .map(|(row, mark)| MarkView {
            row,
            kind: match mark.state {
                MarkState::Prompt | MarkState::Finished(None) => MarkKind::Prompt,
                MarkState::Running => MarkKind::Running,
                MarkState::Finished(Some(0)) => MarkKind::Success,
                MarkState::Finished(Some(_)) => MarkKind::Failure,
            },
        })
        .collect()
}

/// Search matches that intersect the viewport, split per row.
pub fn search_highlights(
    search: &Search,
    viewport_offset: usize,
    vis_rows: usize,
    cols: usize,
) -> Vec<Highlight> {
    let offset = viewport_offset as i64;
    let mut out = Vec::new();
    for (index, found) in search.matches.iter().enumerate() {
        let (r0, c0) = found.start;
        let (r1, c1) = found.end;
        if r1 + offset < 0 || r0 + offset >= vis_rows as i64 {
            continue;
        }
        let kind = if index == search.index {
            HighlightKind::Current
        } else {
            HighlightKind::Match
        };
        for row in r0.max(-offset)..=r1.min(vis_rows as i64 - 1 - offset) {
            let start = if row == r0 { c0 } else { 0 };
            let end = if row == r1 { c1 + 1 } else { cols };
            out.push(Highlight {
                row: (row + offset) as usize,
                c0: start,
                c1: end.min(cols),
                kind,
            });
        }
        if out.len() >= MAX_HIGHLIGHTS {
            break;
        }
    }
    out
}

/// Failed commands and search matches on the scrollbar track.
pub fn scroll_ticks(state: &TerminalState, search: &Search) -> Vec<ScrollTick> {
    let mut ticks = Vec::new();
    for mark in &state.marks {
        if matches!(mark.state, MarkState::Finished(Some(code)) if code != 0) {
            ticks.push(ScrollTick {
                grid_row: state.grid_row_of(mark.row),
                rgb: FAILURE_RGB,
            });
        }
    }
    let mut last_row = i64::MIN;
    for (index, found) in search.matches.iter().enumerate() {
        let current = index == search.index;
        if found.start.0 == last_row && !current {
            continue;
        }
        last_row = found.start.0;
        ticks.push(ScrollTick {
            grid_row: found.start.0,
            rgb: if current { CURRENT_RGB } else { MATCH_RGB },
        });
    }
    if ticks.len() > MAX_TICKS {
        // Keep the current match visible when thinning dense results.
        let step = ticks.len().div_ceil(MAX_TICKS);
        let keep_current = ticks.iter().copied().find(|t| t.rgb == CURRENT_RGB);
        ticks = ticks.into_iter().step_by(step).collect();
        ticks.extend(keep_current);
    }
    ticks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;

    fn searched(term: &Terminal, query: &str) -> Search {
        let mut search = Search::default();
        search.query = query.into();
        search.refresh(&term.state);
        search
    }

    #[test]
    fn highlights_split_across_rows_and_follow_the_viewport() {
        let mut t = Terminal::new(5, 3);
        t.process(b"abXYZ12\r\nXY");
        let search = searched(&t, "XYZ12");
        let rows = search_highlights(&search, 0, 3, 5);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].row, rows[0].c0, rows[0].c1), (0, 2, 5));
        assert_eq!((rows[1].row, rows[1].c0, rows[1].c1), (1, 0, 2));
        assert_eq!(rows[0].kind, HighlightKind::Current);
    }

    #[test]
    fn matches_outside_the_viewport_are_skipped() {
        let mut t = Terminal::new(6, 2);
        t.process(b"hit\r\nb\r\nc\r\nd");
        let search = searched(&t, "hit");
        assert!(search_highlights(&search, 0, 2, 6).is_empty());
        let scrolled = search_highlights(&search, t.state.scrollback.len(), 2, 6);
        assert_eq!(scrolled.len(), 1);
        assert_eq!(scrolled[0].row, 0);
    }

    #[test]
    fn current_match_is_distinct() {
        let mut t = Terminal::new(10, 2);
        t.process(b"aa aa");
        let mut search = searched(&t, "aa");
        search.next(false);
        let rows = search_highlights(&search, 0, 2, 10);
        assert_eq!(rows[0].kind, HighlightKind::Match);
        assert_eq!(rows[1].kind, HighlightKind::Current);
    }

    #[test]
    fn marks_map_to_gutter_colors() {
        let mut t = Terminal::new(20, 6);
        t.process(b"\x1b]133;A\x07$ ok\r\n\x1b]133;C;ok\x07x\r\n\x1b]133;D;0\x07");
        t.process(b"\x1b]133;A\x07$ bad\r\n\x1b]133;C;bad\x07y\r\n\x1b]133;D;2\x07");
        t.process(b"\x1b]133;A\x07$ ");
        let kinds: Vec<MarkKind> = mark_views(&t.state, 6)
            .into_iter()
            .map(|m| m.kind)
            .collect();
        assert_eq!(
            kinds,
            [MarkKind::Success, MarkKind::Failure, MarkKind::Prompt]
        );
    }

    #[test]
    fn ticks_mark_failures_and_matches() {
        let mut t = Terminal::new(20, 6);
        t.process(b"\x1b]133;A\x07$ bad\r\n\x1b]133;C;bad\x07needle\r\n\x1b]133;D;1\x07");
        let search = searched(&t, "needle");
        let ticks = scroll_ticks(&t.state, &search);
        assert!(ticks.iter().any(|t| t.rgb == FAILURE_RGB));
        assert!(ticks.iter().any(|t| t.rgb == CURRENT_RGB));
    }
}
