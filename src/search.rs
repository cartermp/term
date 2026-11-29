//! Literal scrollback search with cell coordinates, including soft wraps.
use crate::terminal::TerminalState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: (i64, usize),
    pub end: (i64, usize),
}

pub fn find_all(state: &TerminalState, query: &str) -> Vec<Match> {
    if query.is_empty() {
        return Vec::new();
    }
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
            for (offset, _) in text.match_indices(query) {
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
