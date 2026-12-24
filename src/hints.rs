//! Quick-select: find URLs, paths, hashes… on screen and label them.
use crate::terminal::TerminalState;
use crate::textscan::{self, HintKind};

pub const ALPHABET: &str = "asdfghjklqwertyuiopzxcvbnm";
pub const MAX_TARGETS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// Viewport row where the target starts.
    pub row: usize,
    pub col0: usize,
    /// Exclusive; clipped to the first row for wrapped targets.
    pub col1: usize,
    pub kind: HintKind,
    pub text: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    /// No label starts with the typed text.
    None,
    /// Still ambiguous; this many labels match.
    Partial(usize),
    /// Index into the target list.
    Exact(usize),
}

/// Targets in the visible viewport, labelled starting from the bottom.
///
/// `exists` decides whether a quoted name with spaces is really a file.
pub fn collect(
    state: &TerminalState,
    vis_rows: usize,
    exists: impl Fn(&str) -> bool,
) -> Vec<Target> {
    let rows = vis_rows.min(state.rows);
    let cols = state.cols.max(1);
    let mut targets = Vec::new();
    let mut row = 0;
    while row < rows {
        let first = row;
        while row + 1 < rows && state.visual_row_wrapped(row) {
            row += 1;
        }
        let last = row;
        row += 1;
        let mut chars = Vec::with_capacity((last - first + 1) * cols);
        for r in first..=last {
            for col in 0..cols {
                chars.push(state.visual_cell(r, col).c);
            }
        }
        for hint in textscan::scan_hints_with(&chars, &exists) {
            let start_row = first + hint.start / cols;
            let col0 = hint.start % cols;
            let col1 = if (hint.end - 1) / cols == hint.start / cols {
                hint.end - (hint.start / cols) * cols
            } else {
                cols
            };
            targets.push(Target {
                row: start_row,
                col0,
                col1,
                kind: hint.kind,
                text: hint.text,
                label: String::new(),
            });
        }
    }
    targets.sort_by(|a, b| b.row.cmp(&a.row).then(a.col0.cmp(&b.col0)));
    targets.truncate(MAX_TARGETS);
    let labels = textscan::assign_labels(targets.len(), ALPHABET);
    for (target, label) in targets.iter_mut().zip(labels) {
        target.label = label;
    }
    targets
}

/// Match typed characters (case-insensitive) against the labels.
pub fn match_typed(targets: &[Target], typed: &str) -> Typed {
    if typed.is_empty() {
        return Typed::Partial(targets.len());
    }
    let typed = typed.to_lowercase();
    let mut count = 0;
    let mut found = None;
    for (index, target) in targets.iter().enumerate() {
        if target.label.starts_with(&typed) {
            count += 1;
            if target.label == typed {
                found = Some(index);
            }
        }
    }
    match (found, count) {
        (Some(index), _) => Typed::Exact(index),
        (None, 0) => Typed::None,
        (None, n) => Typed::Partial(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;

    fn screen(cols: usize, rows: usize, text: &str) -> Terminal {
        let mut t = Terminal::new(cols, rows);
        t.process(text.as_bytes());
        t
    }

    #[test]
    fn quoted_names_with_spaces_are_targets_only_when_they_exist() {
        let t = screen(60, 2, "'my file.txt' and 'see main.rs'");
        let texts: Vec<String> = collect(&t.state, 2, |name| name == "my file.txt")
            .into_iter()
            .map(|t| t.text)
            .collect();
        assert_eq!(texts, ["my file.txt", "main.rs"]);
    }

    #[test]
    fn finds_urls_paths_and_hashes_and_labels_from_the_bottom() {
        let t = screen(
            60,
            4,
            "see https://example.com/a for docs\r\nerror at src/main.rs:42:5\r\ncommit deadbeef1234",
        );
        let targets = collect(&t.state, 4, |_| false);
        let texts: Vec<&str> = targets.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.contains(&"https://example.com/a"), "{texts:?}");
        assert!(
            texts.iter().any(|t| t.starts_with("src/main.rs")),
            "{texts:?}"
        );
        assert!(texts.contains(&"deadbeef1234"), "{texts:?}");
        assert_eq!(targets[0].label, "a");
        assert_eq!(targets[0].kind, HintKind::GitHash);
        assert!(targets.windows(2).all(|w| w[0].row >= w[1].row));
    }

    #[test]
    fn wrapped_urls_are_one_target_on_their_first_row() {
        let t = screen(20, 3, "go to https://example.com/very/long/path now");
        let targets = collect(&t.state, 3, |_| false);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].text, "https://example.com/very/long/path");
        assert_eq!(
            (targets[0].row, targets[0].col0, targets[0].col1),
            (0, 6, 20)
        );
    }

    #[test]
    fn single_row_extents_are_cell_exact() {
        let t = screen(40, 2, "x https://a.io/b y");
        let targets = collect(&t.state, 2, |_| false);
        assert_eq!((targets[0].col0, targets[0].col1), (2, 16));
    }

    #[test]
    fn typed_labels_narrow_and_resolve() {
        let t = screen(80, 2, "a@b.io c@d.io");
        let targets = collect(&t.state, 2, |_| false);
        assert_eq!(targets.len(), 2);
        assert_eq!(match_typed(&targets, ""), Typed::Partial(2));
        assert_eq!(match_typed(&targets, "A"), Typed::Exact(0));
        assert_eq!(match_typed(&targets, "s"), Typed::Exact(1));
        assert_eq!(match_typed(&targets, "9"), Typed::None);
    }

    #[test]
    fn many_targets_use_longer_labels_that_stay_prefix_free() {
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&format!("a{i}@b.io\r\n"));
        }
        let t = screen(30, 45, &text);
        let targets = collect(&t.state, 45, |_| false);
        assert_eq!(targets.len(), 40);
        assert!(targets.iter().all(|t| t.label.len() == 2));
        assert_eq!(match_typed(&targets, "a"), Typed::Partial(26));
        for a in &targets {
            for b in &targets {
                assert!(a == b || !b.label.starts_with(&a.label));
            }
        }
    }

    #[test]
    fn empty_screens_have_no_targets() {
        let t = screen(20, 3, "plain words here");
        assert!(collect(&t.state, 3, |_| false).is_empty());
    }
}
