//! Literal scrollback search with cell coordinates, including soft wraps.
use crate::terminal::TerminalState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: (i64, usize),
    pub end: (i64, usize),
}

/// Literal search. Like vim's smartcase, a query without upper-case ASCII
/// letters matches regardless of case; any capital makes it exact.
pub fn find_all(state: &TerminalState, query: &str) -> Vec<Match> {
    if query.is_empty() {
        return Vec::new();
    }
    let ignore_case = !query.bytes().any(|b| b.is_ascii_uppercase());
    let folded_query = query.to_ascii_lowercase();
    let query = if ignore_case {
        folded_query.as_str()
    } else {
        query
    };
    let history = if state.is_alt_screen() {
        0
    } else {
        state.scrollback.len()
    };
    let mut text = String::new();
    let mut positions = Vec::new();
    let mut matches = Vec::new();
    for index in 0..history + state.rows {
        let (row, wrapped) = if index < history {
            (&state.scrollback[index], state.scrollback_wrapped[index])
        } else {
            (
                &state.grid[index - history],
                state.grid_wrapped[index - history],
            )
        };
        let grid_row = index as i64 - history as i64;
        for (col, cell) in row.iter().enumerate() {
            if cell.is_wide_continuation() {
                continue;
            }
            for c in std::iter::once(cell.c).chain(cell.combining_chars().iter().copied()) {
                let offset = text.len();
                text.push(c);
                positions.extend(std::iter::repeat_n((grid_row, col), text.len() - offset));
            }
        }
        // Stored history trims trailing default blanks, but a soft wrap still
        // has the original physical width. Preserve spaces within that line.
        if wrapped {
            for col in row.len()..state.cols {
                text.push(' ');
                positions.push((grid_row, col));
            }
        }
        if !wrapped || index + 1 == history + state.rows {
            let haystack = if ignore_case {
                text.to_ascii_lowercase()
            } else {
                text.clone()
            };
            for (offset, _) in haystack.match_indices(query) {
                let mut end = positions[offset + query.len() - 1];
                let row = if end.0 < 0 {
                    &state.scrollback[(history as i64 + end.0) as usize]
                } else {
                    &state.grid[end.0 as usize]
                };
                if row.get(end.1).is_some_and(|cell| cell.wide) {
                    end.1 += 1;
                }
                matches.push(Match {
                    start: positions[offset],
                    end,
                });
                if matches.len() >= 10_000 {
                    return matches;
                }
            }
            text.clear();
            positions.clear();
        }
    }
    matches
}

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub matches: Vec<Match>,
    pub index: usize,
    /// Bottom row of the view (absolute, see `semantic`) when Find opened, so
    /// each edit of the query searches from where the user was looking.
    pub origin: u64,
    generation: u64,
    dimensions: (usize, usize),
}

impl Search {
    pub fn refresh(&mut self, state: &TerminalState) {
        self.matches = find_all(state, &self.query);
        self.index = self.index.min(self.matches.len().saturating_sub(1));
        self.generation = state.generation;
        self.dimensions = (state.cols, state.rows);
    }
    /// Record the current view as the place new queries search from.
    pub fn anchor(&mut self, state: &TerminalState) {
        let bottom = state.rows as i64 - 1 - state.viewport_offset as i64;
        self.origin = (state.lines_scrolled as i64 + bottom).max(0) as u64;
    }
    /// Select the match closest to the anchored view: the last one at or above
    /// its bottom edge, or the first one below.
    pub fn select_nearest(&mut self, state: &TerminalState) {
        let bottom = self.origin as i64 - state.lines_scrolled as i64;
        self.index = self
            .matches
            .partition_point(|found| found.start.0 <= bottom)
            .saturating_sub(1);
    }
    pub fn stale(&self, state: &TerminalState) -> bool {
        self.generation != state.generation || self.dimensions != (state.cols, state.rows)
    }
    pub fn next(&mut self, reverse: bool) {
        if self.matches.is_empty() {
            return;
        }
        self.index = if reverse {
            (self.index + self.matches.len() - 1) % self.matches.len()
        } else {
            (self.index + 1) % self.matches.len()
        };
    }
    pub fn current(&self) -> Option<Match> {
        self.matches.get(self.index).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;
    #[test]
    fn a_new_query_starts_at_the_match_nearest_the_view() {
        let mut term = Terminal::new(10, 3);
        term.process(b"hit 1\r\nhit 2\r\nx\r\nhit 3\r\ny\r\nz\r\nhit 4");
        let mut search = Search {
            query: "hit".into(),
            ..Search::default()
        };
        let mut select = |state: &TerminalState| {
            search.anchor(state);
            search.refresh(state);
            search.select_nearest(state);
            search.index
        };
        assert_eq!(select(&term.state), 3);
        term.state.viewport_offset = 2;
        assert_eq!(select(&term.state), 2);
        term.state.viewport_offset = 4;
        assert_eq!(select(&term.state), 1);
    }

    #[test]
    fn search_crosses_soft_wraps_and_maps_utf8_to_cells() {
        let mut term = Terminal::new(5, 3);
        term.process("ab中efgh\r\nnew".as_bytes());
        let matches = find_all(&term.state, "中ef");
        assert_eq!(
            matches,
            vec![Match {
                start: (0, 2),
                end: (1, 0)
            }]
        );
        assert!(find_all(&term.state, "ghnew").is_empty());
    }
    #[test]
    fn lowercase_queries_ignore_case_but_capitals_are_exact() {
        let mut term = Terminal::new(30, 2);
        term.process(b"Error: error ERROR");
        assert_eq!(find_all(&term.state, "error").len(), 3);
        assert_eq!(find_all(&term.state, "Error").len(), 1);
        assert_eq!(find_all(&term.state, "ERROR").len(), 1);
        assert_eq!(find_all(&term.state, "eRror").len(), 0);
    }
    #[test]
    fn history_search_survives_streaming_refresh_and_cycles() {
        let mut term = Terminal::new(20, 2);
        term.process(b"needle\r\nsecond needle\r\nlast");
        let mut search = Search {
            query: "needle".into(),
            ..Default::default()
        };
        search.refresh(&term.state);
        assert_eq!(search.matches.len(), 2);
        assert_eq!(search.current().unwrap().start, (-1, 0));
        search.next(true);
        assert_eq!(search.index, 1);
        search.next(false);
        assert_eq!(search.index, 0);
        term.process(b" more");
        assert!(search.stale(&term.state));
        search.refresh(&term.state);
        assert!(!search.stale(&term.state));
    }
}
