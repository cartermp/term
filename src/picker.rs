//! UI-agnostic model for the command palette, history picker and context
//! menu: fuzzy filtering, selection, a scrolling window and transient toasts.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const CONSECUTIVE_BONUS: i32 = 36;
const START_BONUS: i32 = 64;
const SEPARATOR_BONUS: i32 = 48;
const CAMEL_BONUS: i32 = 40;
const PREFIX_BONUS: i32 = 48;
const EXACT_BONUS: i32 = 500;
const GAP_START_PENALTY: i32 = 6;
const GAP_EXTEND_PENALTY: i32 = 3;
const LEAD_PENALTY: i32 = 3;
const LEAD_PENALTY_CAP: usize = 10;
const LENGTH_PENALTY_CAP: usize = 32;
// Above this many table cells the exact alignment search is replaced by a
// linear greedy one so pathological inputs stay cheap.
const MAX_DP_CELLS: usize = 1 << 16;
const NO_SCORE: i32 = i32::MIN / 2;

const MAX_QUERY_CHARS: usize = 256;
const MIN_VISIBLE: usize = 1;
const MAX_VISIBLE: usize = 100;
const DEFAULT_VISIBLE: usize = 10;

const MAX_TOASTS: usize = 4;
const MAX_TOAST_CHARS: usize = 200;

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '/' | '.' | ':' | '>' | '(' | ')')
}

// Uppercase query letters must match exactly; everything else ignores case.
fn char_matches(q: char, c: char, c_lower: char) -> bool {
    if q.is_uppercase() {
        q == c
    } else {
        q == c || q == c_lower
    }
}

fn is_subsequence(word: &[char], candidate: &str) -> bool {
    let mut next = 0;
    for c in candidate.chars() {
        if next < word.len() && char_matches(word[next], c, fold(c)) {
            next += 1;
        }
    }
    next == word.len()
}

fn boundary_bonus(prev: Option<char>, cur: char) -> i32 {
    match prev {
        None => START_BONUS,
        Some(p) if is_separator(p) => SEPARATOR_BONUS,
        Some(p) if p.is_lowercase() && cur.is_uppercase() => CAMEL_BONUS,
        _ => 0,
    }
}

fn lead_penalty(first: usize) -> i32 {
    LEAD_PENALTY * first.min(LEAD_PENALTY_CAP) as i32
}

fn gap_penalty(skipped: usize) -> i32 {
    GAP_START_PENALTY + GAP_EXTEND_PENALTY * skipped as i32
}

struct Prepared {
    chars: Vec<char>,
    lower: Vec<char>,
    bonus: Vec<i32>,
}

impl Prepared {
    fn new(candidate: &str) -> Self {
        let chars: Vec<char> = candidate.chars().collect();
        let lower = chars.iter().map(|&c| fold(c)).collect();
        let bonus = chars
            .iter()
            .enumerate()
            .map(|(i, &c)| boundary_bonus(i.checked_sub(1).map(|p| chars[p]), c))
            .collect();
        Self {
            chars,
            lower,
            bonus,
        }
    }

    fn matches_at(&self, q: char, i: usize) -> bool {
        char_matches(q, self.chars[i], self.lower[i])
    }

    fn length_penalty(&self) -> i32 {
        self.chars.len().min(LENGTH_PENALTY_CAP) as i32
    }

    fn is_prefix(&self, word: &[char]) -> bool {
        word.len() <= self.chars.len() && (0..word.len()).all(|i| self.matches_at(word[i], i))
    }

    fn alignment_score(&self, indices: &[usize]) -> i32 {
        let mut score = 0;
        let mut prev: Option<usize> = None;
        for &i in indices {
            score += self.bonus[i];
            score += match prev {
                None => -lead_penalty(i),
                Some(p) if p + 1 == i => CONSECUTIVE_BONUS,
                Some(p) => -gap_penalty(i - p - 1),
            };
            prev = Some(i);
        }
        score
    }

    fn best_alignment(&self, word: &[char]) -> Option<(i32, Vec<usize>)> {
        let mut best = if self.chars.len().saturating_mul(word.len()) <= MAX_DP_CELLS {
            self.dp_alignment(word)?
        } else {
            self.greedy_alignment(word)?
        };
        if self.is_prefix(word) {
            let indices: Vec<usize> = (0..word.len()).collect();
            let mut score = self.alignment_score(&indices) + PREFIX_BONUS;
            if word.len() == self.chars.len() {
                score += EXACT_BONUS;
            }
            if score >= best.0 {
                best = (score, indices);
            }
        }
        Some(best)
    }

    // Best-scoring subsequence alignment. `score[j][i]` is the best score with
    // word char `j` matched at candidate position `i`; the gap transition is
    // kept O(1) by tracking the running max of `score + GAP_EXTEND * i`.
    fn dp_alignment(&self, word: &[char]) -> Option<(i32, Vec<usize>)> {
        let n = self.chars.len();
        let m = word.len();
        if m == 0 || n < m {
            return None;
        }
        let mut score = vec![NO_SCORE; n * m];
        let mut parent = vec![0usize; n * m];
        for j in 0..m {
            let mut gap_best = NO_SCORE;
            let mut gap_arg = 0;
            for i in 0..n {
                if j > 0 && i >= 2 {
                    let p = score[(j - 1) * n + i - 2];
                    if p > NO_SCORE {
                        let v = p + GAP_EXTEND_PENALTY * (i - 2) as i32;
                        if v > gap_best {
                            gap_best = v;
                            gap_arg = i - 2;
                        }
                    }
                }
                if !self.matches_at(word[j], i) {
                    continue;
                }
                if j == 0 {
                    score[i] = self.bonus[i] - lead_penalty(i);
                    continue;
                }
                let mut best = NO_SCORE;
                let mut arg = 0;
                if i >= 1 {
                    let p = score[(j - 1) * n + i - 1];
                    if p > NO_SCORE {
                        best = p + CONSECUTIVE_BONUS;
                        arg = i - 1;
                    }
                }
                if gap_best > NO_SCORE {
                    let v = gap_best - GAP_START_PENALTY - GAP_EXTEND_PENALTY * (i - 1) as i32;
                    if v > best {
                        best = v;
                        arg = gap_arg;
                    }
                }
                if best > NO_SCORE {
                    score[j * n + i] = best + self.bonus[i];
                    parent[j * n + i] = arg;
                }
            }
        }
        let last = (m - 1) * n;
        let mut end = None;
        let mut best = NO_SCORE;
        for i in 0..n {
            if score[last + i] > best {
                best = score[last + i];
                end = Some(i);
            }
        }
        let mut i = end?;
        let mut indices = vec![0; m];
        for j in (0..m).rev() {
            indices[j] = i;
            i = parent[j * n + i];
        }
        Some((best, indices))
    }

    // Leftmost match, then tightened backwards from its end.
    fn greedy_alignment(&self, word: &[char]) -> Option<(i32, Vec<usize>)> {
        let m = word.len();
        let mut next = 0;
        let mut end = None;
        for i in 0..self.chars.len() {
            if next < m && self.matches_at(word[next], i) {
                next += 1;
                if next == m {
                    end = Some(i);
                    break;
                }
            }
        }
        let mut i = end? + 1;
        let mut indices = vec![0; m];
        let mut j = m;
        while j > 0 {
            i -= 1;
            if self.matches_at(word[j - 1], i) {
                j -= 1;
                indices[j] = i;
            }
        }
        Some((self.alignment_score(&indices), indices))
    }
}

/// Fuzzy score: `None` when `query` does not match `candidate`.
///
/// Whitespace-separated query words must all match; each is a case-smart
/// subsequence (uppercase query letters match exactly, others ignore case).
/// Returns the score (higher is better) and the matched char indices
/// (ascending, deduplicated) of `candidate`. An empty query matches
/// everything with score 0.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let words: Vec<Vec<char>> = query
        .split_whitespace()
        .map(|w| w.chars().collect())
        .collect();
    if words.is_empty() {
        return Some((0, Vec::new()));
    }
    if !words.iter().all(|w| is_subsequence(w, candidate)) {
        return None;
    }
    let prepared = Prepared::new(candidate);
    let mut total = 0;
    let mut indices = Vec::new();
    for word in &words {
        let (score, found) = prepared.best_alignment(word)?;
        total += score;
        indices.extend(found);
    }
    indices.sort_unstable();
    indices.dedup();
    Some((total - prepared.length_penalty(), indices))
}

// Every query word must case-insensitively start at a word boundary of the
// candidate (start, after a separator, or a camelCase hump).
fn prefix_match(query: &str, candidate: &str) -> Option<Vec<usize>> {
    let words: Vec<Vec<char>> = query
        .split_whitespace()
        .map(|w| w.chars().map(fold).collect())
        .collect();
    if words.is_empty() {
        return Some(Vec::new());
    }
    let prepared = Prepared::new(candidate);
    let mut indices = Vec::new();
    for word in &words {
        let start = (0..prepared.chars.len()).find(|&p| {
            prepared.bonus[p] > 0
                && prepared.lower.len() - p >= word.len()
                && prepared.lower[p..p + word.len()] == word[..]
        })?;
        indices.extend(start..start + word.len());
    }
    indices.sort_unstable();
    indices.dedup();
    Some(indices)
}

#[derive(Clone, Debug)]
pub struct Item<T> {
    pub label: String,
    /// Right-aligned secondary text such as a keyboard shortcut; may be empty.
    pub detail: String,
    pub value: T,
    /// Disabled items are dimmed and skipped by selection movement and accept.
    pub enabled: bool,
    /// Draw a separator above this item; ignored while a query is active.
    pub separator_before: bool,
}

impl<T> Item<T> {
    pub fn new(label: impl Into<String>, value: T) -> Self {
        Self {
            label: label.into(),
            detail: String::new(),
            value,
            enabled: true,
            separator_before: false,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    pub fn separated(mut self) -> Self {
        self.separator_before = true;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterMode {
    /// Fuzzy subsequence match, ranked by score.
    Fuzzy,
    /// Every query word must match case-insensitively at a word start of the
    /// label; the original order is kept.
    Prefix,
}

#[derive(Clone, Debug)]
struct Entry {
    index: usize,
    matches: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Picker<T> {
    items: Vec<Item<T>>,
    query: String,
    query_chars: usize,
    mode: FilterMode,
    max_visible: usize,
    filtered: Vec<Entry>,
    selected: usize,
    scroll: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    /// Index into the original item list.
    pub index: usize,
    pub label: &'a str,
    pub detail: &'a str,
    /// Char indices in `label` to highlight.
    pub matches: &'a [usize],
    pub selected: bool,
    pub enabled: bool,
    pub separator_before: bool,
}

impl<T> Picker<T> {
    pub fn new(items: Vec<Item<T>>) -> Self {
        let mut picker = Self {
            items,
            query: String::new(),
            query_chars: 0,
            mode: FilterMode::Fuzzy,
            max_visible: DEFAULT_VISIBLE,
            filtered: Vec::new(),
            selected: 0,
            scroll: 0,
        };
        picker.refilter();
        picker
    }

    pub fn with_max_visible(mut self, n: usize) -> Self {
        self.max_visible = n.clamp(MIN_VISIBLE, MAX_VISIBLE);
        self.fix_scroll();
        self
    }

    pub fn with_mode(mut self, mode: FilterMode) -> Self {
        self.mode = mode;
        self.refilter();
        self
    }

    pub fn mode(&self) -> FilterMode {
        self.mode
    }

    pub fn items(&self) -> &[Item<T>] {
        &self.items
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Replaces the query (control chars dropped, limited to 256 chars).
    pub fn set_query(&mut self, q: &str) {
        self.query.clear();
        self.query_chars = 0;
        self.append_query(q);
        self.refilter();
    }

    pub fn push_str(&mut self, s: &str) {
        if self.append_query(s) {
            self.refilter();
        }
    }

    pub fn pop_char(&mut self) {
        if self.query.pop().is_some() {
            self.query_chars -= 1;
            self.refilter();
        }
    }

    pub fn delete_word(&mut self) {
        let before = self.query.len();
        self.query.truncate(self.query.trim_end().len());
        let word_start = self
            .query
            .char_indices()
            .rfind(|(_, c)| c.is_whitespace())
            .map_or(0, |(p, c)| p + c.len_utf8());
        self.query.truncate(word_start);
        if self.query.len() != before {
            self.query_chars = self.query.chars().count();
            self.refilter();
        }
    }

    pub fn clear_query(&mut self) {
        self.query.clear();
        self.query_chars = 0;
        self.refilter();
    }

    pub fn len(&self) -> usize {
        self.filtered.len()
    }

    pub fn is_empty(&self) -> bool {
        self.filtered.is_empty()
    }

    pub fn total(&self) -> usize {
        self.items.len()
    }

    pub fn max_visible(&self) -> usize {
        self.max_visible
    }

    /// Moves the selection by `delta` enabled rows (negative = up), wrapping
    /// around at the ends. No-op when no row is enabled.
    pub fn move_selection(&mut self, delta: isize) {
        let count = self.enabled_count();
        if count == 0 || delta == 0 {
            return;
        }
        let rank = self.filtered[..self.selected.min(self.filtered.len())]
            .iter()
            .filter(|e| self.items[e.index].enabled)
            .count();
        let target = (rank as i128 + delta as i128).rem_euclid(count as i128) as usize;
        if let Some(pos) = self.nth_enabled(target) {
            self.selected = pos;
            self.fix_scroll();
        }
    }

    /// Moves by `pages * max_visible` rows without wrapping, then lands on the
    /// nearest enabled row.
    pub fn page(&mut self, pages: isize) {
        if pages == 0 || self.filtered.is_empty() || self.enabled_count() == 0 {
            return;
        }
        let step = pages.saturating_mul(self.max_visible as isize);
        let last = (self.filtered.len() - 1) as isize;
        let target = (self.selected as isize).saturating_add(step).clamp(0, last) as usize;
        if let Some(pos) = self.nearest_enabled(target, pages > 0) {
            self.selected = pos;
            self.fix_scroll();
        }
    }

    pub fn select_first(&mut self) {
        if let Some(pos) = self.first_enabled() {
            self.selected = pos;
            self.fix_scroll();
        }
    }

    pub fn select_last(&mut self) {
        if let Some(pos) = self.last_enabled() {
            self.selected = pos;
            self.fix_scroll();
        }
    }

    /// Selects the row at `visible_row` within `visible()`; false when it is
    /// out of range or disabled.
    pub fn select_row(&mut self, visible_row: usize) -> bool {
        if visible_row >= self.max_visible {
            return false;
        }
        let pos = self.scroll + visible_row;
        if self.is_enabled_at(pos) {
            self.selected = pos;
            true
        } else {
            false
        }
    }

    pub fn selected(&self) -> Option<&Item<T>> {
        let item = &self.items[self.filtered.get(self.selected)?.index];
        item.enabled.then_some(item)
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected().map(|_| self.filtered[self.selected].index)
    }

    pub fn selected_value(&self) -> Option<&T> {
        self.selected().map(|item| &item.value)
    }

    pub fn visible(&self) -> Vec<Row<'_>> {
        let separators = self.query.split_whitespace().next().is_none();
        let end = (self.scroll + self.max_visible).min(self.filtered.len());
        (self.scroll..end)
            .map(|pos| {
                let entry = &self.filtered[pos];
                let item = &self.items[entry.index];
                Row {
                    index: entry.index,
                    label: &item.label,
                    detail: &item.detail,
                    matches: &entry.matches,
                    selected: pos == self.selected && item.enabled,
                    enabled: item.enabled,
                    separator_before: separators && item.separator_before,
                }
            })
            .collect()
    }

    pub fn hidden_above(&self) -> usize {
        self.scroll
    }

    pub fn hidden_below(&self) -> usize {
        self.filtered
            .len()
            .saturating_sub(self.scroll + self.max_visible)
    }

    // Returns whether anything was appended.
    fn append_query(&mut self, s: &str) -> bool {
        let mut changed = false;
        for c in s.chars().filter(|c| !c.is_control()) {
            if self.query_chars >= MAX_QUERY_CHARS {
                break;
            }
            self.query.push(c);
            self.query_chars += 1;
            changed = true;
        }
        changed
    }

    fn enabled_positions(&self) -> impl Iterator<Item = usize> + '_ {
        self.filtered
            .iter()
            .enumerate()
            .filter(|(_, e)| self.items[e.index].enabled)
            .map(|(pos, _)| pos)
    }

    fn enabled_count(&self) -> usize {
        self.enabled_positions().count()
    }

    fn first_enabled(&self) -> Option<usize> {
        self.enabled_positions().next()
    }

    fn nth_enabled(&self, n: usize) -> Option<usize> {
        self.enabled_positions().nth(n)
    }

    fn last_enabled(&self) -> Option<usize> {
        self.filtered
            .iter()
            .rposition(|e| self.items[e.index].enabled)
    }

    fn is_enabled_at(&self, pos: usize) -> bool {
        self.filtered
            .get(pos)
            .is_some_and(|e| self.items[e.index].enabled)
    }

    fn nearest_enabled(&self, target: usize, prefer_down: bool) -> Option<usize> {
        for distance in 0..self.filtered.len() {
            let down = target
                .checked_add(distance)
                .filter(|&p| self.is_enabled_at(p));
            let up = target
                .checked_sub(distance)
                .filter(|&p| self.is_enabled_at(p));
            let found = if prefer_down {
                down.or(up)
            } else {
                up.or(down)
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    fn refilter(&mut self) {
        let query = self.query.as_str();
        let no_words = query.split_whitespace().next().is_none();
        self.filtered = if no_words {
            (0..self.items.len())
                .map(|index| Entry {
                    index,
                    matches: Vec::new(),
                })
                .collect()
        } else {
            match self.mode {
                FilterMode::Fuzzy => {
                    let mut scored: Vec<(i32, Entry)> = self
                        .items
                        .iter()
                        .enumerate()
                        .filter_map(|(index, item)| {
                            let (score, matches) = fuzzy_score(query, &item.label)?;
                            Some((score, Entry { index, matches }))
                        })
                        .collect();
                    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.index.cmp(&b.1.index)));
                    scored.into_iter().map(|(_, entry)| entry).collect()
                }
                FilterMode::Prefix => self
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        let matches = prefix_match(query, &item.label)?;
                        Some(Entry { index, matches })
                    })
                    .collect(),
            }
        };
        self.selected = self.first_enabled().unwrap_or(0);
        self.scroll = 0;
        self.fix_scroll();
    }

    // Keeps the selection inside the window and snaps to the list edges when
    // the selection is the first/last enabled row, so leading or trailing
    // disabled rows (headers) stay visible.
    fn fix_scroll(&mut self) {
        let len = self.filtered.len();
        let max_scroll = len.saturating_sub(self.max_visible);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + self.max_visible {
            self.scroll = self.selected + 1 - self.max_visible;
        }
        if self.first_enabled() == Some(self.selected) && self.selected < self.max_visible {
            self.scroll = 0;
        } else if self.last_enabled() == Some(self.selected) && self.selected >= max_scroll {
            self.scroll = max_scroll;
        }
        self.scroll = self.scroll.min(max_scroll);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub expires: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct Toasts {
    queue: VecDeque<Toast>,
}

impl Toasts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shows `text` for `duration` from `now`. An identical text+kind already
    /// queued is refreshed and moved to the back, and a new value for the same
    /// setting ("Opacity 93%") replaces the old one; at most 4 are kept. Control
    /// chars become spaces, the text is capped at 200 chars and blank text is
    /// ignored.
    pub fn push(
        &mut self,
        text: impl Into<String>,
        kind: ToastKind,
        now: Instant,
        duration: Duration,
    ) {
        let text: String = text
            .into()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_TOAST_CHARS)
            .collect();
        if text.trim().is_empty() {
            return;
        }
        let expires = now
            .checked_add(duration)
            .unwrap_or_else(|| now + Duration::from_secs(365 * 24 * 60 * 60));
        let setting = |s: &str| {
            s.strip_suffix('%')
                .and_then(|s| s.rsplit_once(' '))
                .map(|(name, _)| name.to_string())
        };
        let name = setting(&text);
        self.queue.retain(|t| {
            t.kind != kind || (t.text != text && (name.is_none() || setting(&t.text) != name))
        });
        self.queue.push_back(Toast {
            text,
            kind,
            expires,
        });
        while self.queue.len() > MAX_TOASTS {
            self.queue.pop_front();
        }
    }

    /// Removes expired toasts; true if any were removed.
    pub fn prune(&mut self, now: Instant) -> bool {
        let before = self.queue.len();
        self.queue.retain(|t| t.expires > now);
        self.queue.len() != before
    }

    /// Unexpired toasts, oldest first.
    pub fn visible(&self, now: Instant) -> Vec<&Toast> {
        self.queue.iter().filter(|t| t.expires > now).collect()
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.queue.iter().map(|t| t.expires).min()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(q: &str, c: &str) -> i32 {
        fuzzy_score(q, c)
            .unwrap_or_else(|| panic!("{q:?} should match {c:?}"))
            .0
    }

    fn indices(q: &str, c: &str) -> Vec<usize> {
        fuzzy_score(q, c).unwrap().1
    }

    fn picker(labels: &[&str]) -> Picker<usize> {
        Picker::new(
            labels
                .iter()
                .enumerate()
                .map(|(i, l)| Item::new(*l, i))
                .collect(),
        )
    }

    fn numbered(n: usize) -> Picker<usize> {
        Picker::new((0..n).map(|i| Item::new(format!("item {i}"), i)).collect())
    }

    fn visible_indices<T>(p: &Picker<T>) -> Vec<usize> {
        p.visible().iter().map(|r| r.index).collect()
    }

    fn order(p: &Picker<usize>) -> Vec<usize> {
        p.filtered.iter().map(|e| e.index).collect()
    }

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy_score("", "anything"), Some((0, vec![])));
        assert_eq!(fuzzy_score("", ""), Some((0, vec![])));
    }

    #[test]
    fn whitespace_query_matches_everything() {
        assert_eq!(fuzzy_score("  \t ", "abc"), Some((0, vec![])));
    }

    #[test]
    fn subsequence_matches_in_order_only() {
        assert!(fuzzy_score("gco", "git checkout").is_some());
        assert!(fuzzy_score("ba", "ab").is_none());
        assert!(fuzzy_score("abc", "ab").is_none());
        assert!(fuzzy_score("x", "").is_none());
    }

    #[test]
    fn lowercase_query_ignores_case() {
        assert!(fuzzy_score("foo", "FOO bar").is_some());
        assert_eq!(indices("foo", "FooBar"), vec![0, 1, 2]);
    }

    #[test]
    fn uppercase_query_letter_must_match_exactly() {
        assert!(fuzzy_score("Foo", "foo").is_none());
        assert!(fuzzy_score("Foo", "Foobar").is_some());
        assert!(fuzzy_score("fOo", "foo").is_none());
        assert!(fuzzy_score("fOo", "FOo").is_some());
    }

    #[test]
    fn multi_word_requires_every_word() {
        assert!(fuzzy_score("git st", "git status").is_some());
        assert!(fuzzy_score("git zz", "git status").is_none());
        assert!(fuzzy_score("zz git", "git status").is_none());
    }

    #[test]
    fn multi_word_order_is_free() {
        assert!(fuzzy_score("status git", "git status").is_some());
    }

    #[test]
    fn multi_word_indices_are_unioned() {
        assert_eq!(indices("ab bc", "abc"), vec![0, 1, 2]);
        assert_eq!(indices("ab ab", "xabx"), vec![1, 2]);
    }

    #[test]
    fn extra_whitespace_between_words_is_ignored() {
        assert_eq!(
            fuzzy_score("  git   st ", "git status"),
            fuzzy_score("git st", "git status")
        );
    }

    #[test]
    fn prefix_beats_word_start_beats_scattered() {
        let prefix = score("fo", "foo");
        let word_start = score("fo", "bar fo");
        let scattered = score("fo", "xfxo");
        assert!(prefix > word_start, "{prefix} > {word_start}");
        assert!(word_start > scattered, "{word_start} > {scattered}");
    }

    #[test]
    fn shorter_candidate_wins_ties() {
        assert!(score("foo", "foo") > score("foo", "fooo"));
        assert!(score("foo", "foox") > score("foo", "fooxxxx"));
        assert!(score("foo", "foo bar") > score("foo", "foo bar baz"));
    }

    #[test]
    fn exact_equality_beats_longer_prefix_match() {
        assert!(score("term", "term") > score("term", "terminal"));
        assert!(score("Term", "Term") > score("Term", "Terminal"));
    }

    #[test]
    fn consecutive_matches_beat_gapped_ones() {
        assert!(score("abc", "xabc") > score("abc", "xaxbxc"));
    }

    #[test]
    fn late_first_match_is_penalized() {
        assert!(score("z", "xz") > score("z", "xxxxz"));
        assert!(score("zz", "xzz") > score("zz", "xxxxxzz"));
    }

    #[test]
    fn camel_case_boundary_gets_bonus() {
        assert!(score("b", "fooBar") > score("b", "foobar"));
        assert_eq!(indices("fb", "fooBar"), vec![0, 3]);
    }

    #[test]
    fn separator_boundaries_get_bonus() {
        for sep in [' ', '-', '_', '/', '.', ':', '>', '(', ')'] {
            let with_sep = format!("a{sep}b");
            assert!(
                score("ab", &with_sep) > score("ab", "axb"),
                "separator {sep:?}"
            );
        }
    }

    #[test]
    fn best_alignment_beats_leftmost_alignment() {
        assert_eq!(indices("ab", "axxxxxxb ab"), vec![9, 10]);
    }

    #[test]
    fn indices_are_char_indices_not_byte_indices() {
        assert_eq!(indices("wö", "héllo wörld"), vec![6, 7]);
        assert_eq!(indices("p", "🎉party"), vec![1]);
        assert_eq!(indices("é", "héllo"), vec![1]);
    }

    #[test]
    fn unicode_case_folding() {
        assert!(fuzzy_score("é", "É").is_some());
        assert!(fuzzy_score("É", "é").is_none());
    }

    #[test]
    fn indices_are_sorted_and_unique() {
        for (q, c) in [
            ("abab", "abababab"),
            ("a a a", "banana"),
            ("ana ban", "banana"),
        ] {
            let idx = indices(q, c);
            assert!(idx.windows(2).all(|w| w[0] < w[1]), "{idx:?}");
            assert!(idx.iter().all(|&i| i < c.chars().count()));
        }
    }

    #[test]
    fn dp_matches_brute_force_search() {
        fn brute(p: &Prepared, word: &[char], from: usize, acc: &mut Vec<usize>, best: &mut i32) {
            if acc.len() == word.len() {
                *best = (*best).max(p.alignment_score(acc));
                return;
            }
            for i in from..p.chars.len() {
                if p.matches_at(word[acc.len()], i) {
                    acc.push(i);
                    brute(p, word, i + 1, acc, best);
                    acc.pop();
                }
            }
        }
        let cases = [
            ("ab", "a_b ab AB"),
            ("abc", "xaxbxcabcx"),
            ("fb", "foo/barBaz bar"),
            ("tt", "test_Tmux-tab"),
            ("aaa", "aaXaaYaa"),
            ("Cc", "cargo-check Cc"),
            ("lo", "hello world low"),
        ];
        for (q, c) in cases {
            let p = Prepared::new(c);
            let word: Vec<char> = q.chars().collect();
            let mut best = i32::MIN;
            brute(&p, &word, 0, &mut Vec::new(), &mut best);
            let (dp, idx) = p.dp_alignment(&word).unwrap();
            assert_eq!(dp, best, "{q:?} in {c:?}");
            assert_eq!(p.alignment_score(&idx), dp);
        }
    }

    #[test]
    fn huge_inputs_use_greedy_fallback() {
        let candidate = format!("{}ab", "x".repeat(70_000));
        let (_, idx) = fuzzy_score("ab", &candidate).unwrap();
        assert_eq!(idx, vec![70_000, 70_001]);
        assert!(fuzzy_score("ba", &candidate).is_none());
    }

    #[test]
    fn query_longer_than_candidate_does_not_match() {
        assert!(fuzzy_score(&"a".repeat(300), "aaa").is_none());
    }

    #[test]
    fn new_selects_first_enabled_item() {
        let p = Picker::new(vec![
            Item::new("header", 0).disabled(),
            Item::new("a", 1),
            Item::new("b", 2),
        ]);
        assert_eq!(p.selected_index(), Some(1));
        assert_eq!(p.selected_value(), Some(&1));
        assert_eq!(p.selected().map(|i| i.label.as_str()), Some("a"));
        assert_eq!(p.total(), 3);
        assert_eq!(p.max_visible(), 10);
        assert_eq!(p.mode(), FilterMode::Fuzzy);
    }

    #[test]
    fn empty_query_keeps_original_order() {
        let mut p = picker(&["zeta", "alpha", "mid"]);
        assert_eq!(order(&p), vec![0, 1, 2]);
        p.set_query("");
        assert_eq!(order(&p), vec![0, 1, 2]);
    }

    #[test]
    fn filtering_ranks_by_score_then_original_order() {
        let mut p = picker(&["xfxo", "bar fo", "foo", "fox"]);
        p.set_query("fo");
        assert_eq!(order(&p), vec![2, 3, 1, 0]);
        assert_eq!(p.selected_index(), Some(2));
        assert_eq!(p.len(), 4);

        let mut p = picker(&["same", "same", "same"]);
        p.set_query("sa");
        assert_eq!(order(&p), vec![0, 1, 2]);
    }

    #[test]
    fn non_matching_items_are_filtered_out() {
        let mut p = picker(&["alpha", "beta", "gamma"]);
        p.set_query("ta");
        assert_eq!(order(&p), vec![1]);
        assert_eq!(p.len(), 1);
        assert_eq!(p.total(), 3);
    }

    #[test]
    fn selected_is_none_when_everything_is_filtered_out() {
        let mut p = picker(&["alpha", "beta"]);
        p.set_query("zzz");
        assert!(p.is_empty());
        assert!(p.selected().is_none());
        assert!(p.selected_index().is_none());
        assert!(p.selected_value().is_none());
        assert!(p.visible().is_empty());
        p.move_selection(1);
        p.page(1);
        p.select_first();
        p.select_last();
        assert!(!p.select_row(0));
        assert_eq!(p.hidden_above() + p.hidden_below(), 0);
    }

    #[test]
    fn set_query_resets_selection_and_scroll() {
        let mut p = numbered(30).with_max_visible(5);
        p.select_last();
        assert!(p.hidden_above() > 0);
        p.set_query("item");
        assert_eq!(p.selected_index(), Some(0));
        assert_eq!(p.hidden_above(), 0);
        p.move_selection(3);
        p.set_query("item");
        assert_eq!(p.selected_index(), Some(0));
    }

    #[test]
    fn query_change_selects_best_enabled_row() {
        let mut p = Picker::new(vec![
            Item::new("copy", 0).disabled(),
            Item::new("copy path", 1),
            Item::new("paste", 2),
        ]);
        p.set_query("copy");
        assert_eq!(p.selected_index(), Some(1));
    }

    #[test]
    fn selection_wraps_in_both_directions() {
        let mut p = picker(&["a", "b", "c"]);
        p.move_selection(1);
        assert_eq!(p.selected_index(), Some(1));
        p.move_selection(2);
        assert_eq!(p.selected_index(), Some(0));
        p.move_selection(-1);
        assert_eq!(p.selected_index(), Some(2));
        p.move_selection(0);
        assert_eq!(p.selected_index(), Some(2));
        p.move_selection(7);
        assert_eq!(p.selected_index(), Some(0));
        p.move_selection(isize::MIN);
        assert!(p.selected_index().is_some());
    }

    #[test]
    fn movement_skips_disabled_rows_and_wraps_over_them() {
        let mut p = Picker::new(vec![
            Item::new("h", 0).disabled(),
            Item::new("a", 1),
            Item::new("b", 2).disabled(),
            Item::new("c", 3),
            Item::new("d", 4).disabled(),
        ]);
        assert_eq!(p.selected_index(), Some(1));
        p.move_selection(1);
        assert_eq!(p.selected_index(), Some(3));
        p.move_selection(1);
        assert_eq!(p.selected_index(), Some(1));
        p.move_selection(-1);
        assert_eq!(p.selected_index(), Some(3));
        p.move_selection(-1);
        assert_eq!(p.selected_index(), Some(1));
    }

    #[test]
    fn all_disabled_means_no_selection_and_no_op_movement() {
        let mut p = Picker::new(vec![
            Item::new("a", 0).disabled(),
            Item::new("b", 1).disabled(),
        ]);
        assert!(p.selected().is_none());
        p.move_selection(1);
        p.page(1);
        p.select_first();
        p.select_last();
        assert!(p.selected().is_none());
        assert!(p.visible().iter().all(|r| !r.selected && !r.enabled));
    }

    #[test]
    fn selected_is_none_when_selection_row_is_disabled_after_filtering() {
        let mut p = Picker::new(vec![Item::new("alpha", 0).disabled(), Item::new("beta", 1)]);
        p.set_query("alp");
        assert_eq!(p.len(), 1);
        assert!(p.selected().is_none());
    }

    #[test]
    fn disabled_items_still_rank_and_filter() {
        let mut p = Picker::new(vec![Item::new("xfxo", 0), Item::new("foo", 1).disabled()]);
        p.set_query("fo");
        assert_eq!(order(&p), vec![1, 0]);
        assert_eq!(p.selected_index(), Some(0));
    }

    #[test]
    fn page_moves_by_window_without_wrapping() {
        let mut p = numbered(25).with_max_visible(10);
        p.page(1);
        assert_eq!(p.selected_index(), Some(10));
        p.page(1);
        assert_eq!(p.selected_index(), Some(20));
        p.page(1);
        assert_eq!(p.selected_index(), Some(24));
        p.page(1);
        assert_eq!(p.selected_index(), Some(24));
        p.page(-1);
        assert_eq!(p.selected_index(), Some(14));
        p.page(-5);
        assert_eq!(p.selected_index(), Some(0));
        p.page(-1);
        assert_eq!(p.selected_index(), Some(0));
        p.page(isize::MAX);
        assert_eq!(p.selected_index(), Some(24));
    }

    #[test]
    fn page_lands_on_nearest_enabled_row() {
        let mut items: Vec<Item<usize>> = (0..12).map(|i| Item::new(format!("r{i}"), i)).collect();
        items[11] = Item::new("r11", 11).disabled();
        items[10] = Item::new("r10", 10).disabled();
        let mut p = Picker::new(items).with_max_visible(4);
        p.page(5);
        assert_eq!(p.selected_index(), Some(9));
        p.page(-5);
        assert_eq!(p.selected_index(), Some(0));
    }

    #[test]
    fn select_first_and_last_skip_disabled() {
        let mut p = Picker::new(vec![
            Item::new("h", 0).disabled(),
            Item::new("a", 1),
            Item::new("b", 2),
            Item::new("t", 3).disabled(),
        ]);
        p.select_last();
        assert_eq!(p.selected_index(), Some(2));
        p.select_first();
        assert_eq!(p.selected_index(), Some(1));
    }

    #[test]
    fn selected_row_is_always_inside_the_visible_window() {
        let mut p = numbered(23).with_max_visible(5);
        let check = |p: &Picker<usize>| {
            let rows = p.visible();
            assert!(rows.len() <= 5);
            assert_eq!(rows.iter().filter(|r| r.selected).count(), 1, "{rows:?}");
        };
        check(&p);
        for _ in 0..30 {
            p.move_selection(1);
            check(&p);
        }
        for _ in 0..30 {
            p.move_selection(-1);
            check(&p);
        }
        for pages in [1, 1, 1, 1, 1, -1, -1, -3, 2, -9] {
            p.page(pages);
            check(&p);
        }
        p.select_last();
        check(&p);
        p.select_first();
        check(&p);
    }

    #[test]
    fn window_scrolls_minimally_with_the_selection() {
        let mut p = numbered(20).with_max_visible(5);
        assert_eq!(visible_indices(&p), vec![0, 1, 2, 3, 4]);
        p.move_selection(4);
        assert_eq!(p.hidden_above(), 0);
        p.move_selection(1);
        assert_eq!(visible_indices(&p), vec![1, 2, 3, 4, 5]);
        p.move_selection(-1);
        assert_eq!(visible_indices(&p), vec![1, 2, 3, 4, 5]);
        p.move_selection(-4);
        assert_eq!(visible_indices(&p), vec![0, 1, 2, 3, 4]);
        p.move_selection(-1);
        assert_eq!(visible_indices(&p), vec![15, 16, 17, 18, 19]);
        assert_eq!(p.selected_index(), Some(19));
    }

    #[test]
    fn hidden_counts_reflect_scroll_window() {
        let mut p = numbered(12).with_max_visible(5);
        assert_eq!((p.hidden_above(), p.hidden_below()), (0, 7));
        p.select_last();
        assert_eq!((p.hidden_above(), p.hidden_below()), (7, 0));
        p.set_query("item 1");
        assert_eq!(p.len(), 3);
        assert_eq!((p.hidden_above(), p.hidden_below()), (0, 0));
    }

    #[test]
    fn leading_disabled_rows_are_revealed_when_wrapping_to_top() {
        let mut items: Vec<Item<usize>> = vec![Item::new("header", 0).disabled()];
        items.extend((1..10).map(|i| Item::new(format!("r{i}"), i)));
        let mut p = Picker::new(items).with_max_visible(4);
        assert_eq!(visible_indices(&p), vec![0, 1, 2, 3]);
        p.select_last();
        assert_eq!(visible_indices(&p), vec![6, 7, 8, 9]);
        p.move_selection(1);
        assert_eq!(visible_indices(&p), vec![0, 1, 2, 3]);
    }

    #[test]
    fn select_row_picks_by_visible_position() {
        let mut p = numbered(20).with_max_visible(5);
        p.select_last();
        assert_eq!(p.hidden_above(), 15);
        assert!(p.select_row(1));
        assert_eq!(p.selected_index(), Some(16));
        assert_eq!(p.hidden_above(), 15);
        assert!(p.select_row(0));
        assert_eq!(p.selected_index(), Some(15));
    }

    #[test]
    fn select_row_rejects_out_of_range_and_disabled_rows() {
        let mut p = Picker::new(vec![
            Item::new("a", 0),
            Item::new("b", 1).disabled(),
            Item::new("c", 2),
        ])
        .with_max_visible(2);
        assert!(!p.select_row(1));
        assert_eq!(p.selected_index(), Some(0));
        assert!(!p.select_row(2));
        assert!(!p.select_row(99));
        let mut small = numbered(2);
        assert!(!small.select_row(2));
    }

    #[test]
    fn rows_expose_matches_detail_and_flags() {
        let mut p = Picker::new(vec![
            Item::new("Copy", 0).with_detail("Cmd+C"),
            Item::new("Paste", 1).disabled(),
        ]);
        let rows = p.visible();
        assert!(rows[0].enabled && rows[0].selected);
        assert!(!rows[1].enabled && !rows[1].selected);
        p.set_query("cp");
        let rows = p.visible();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0],
            Row {
                index: 0,
                label: "Copy",
                detail: "Cmd+C",
                matches: &[0, 2],
                selected: true,
                enabled: true,
                separator_before: false,
            }
        );
    }

    #[test]
    fn row_index_refers_to_original_item() {
        let mut p = picker(&["alpha", "beta", "gamma"]);
        p.set_query("gam");
        let rows = p.visible();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].index, 2);
        assert_eq!(p.selected_value(), Some(&2));
    }

    #[test]
    fn separators_are_hidden_while_a_query_is_active() {
        let mut p = Picker::new(vec![
            Item::new("copy", 0),
            Item::new("paste", 1).separated(),
        ]);
        assert!(p.visible()[1].separator_before);
        p.push_str(" ");
        assert!(p.visible()[1].separator_before);
        p.set_query("p");
        assert!(p.visible().iter().all(|r| !r.separator_before));
        p.clear_query();
        assert!(p.visible()[1].separator_before);
    }

    #[test]
    fn max_visible_is_clamped() {
        assert_eq!(numbered(1).with_max_visible(0).max_visible(), 1);
        assert_eq!(numbered(1).with_max_visible(1000).max_visible(), 100);
        assert_eq!(numbered(1).with_max_visible(7).max_visible(), 7);
        let p = numbered(5).with_max_visible(0);
        assert_eq!(p.visible().len(), 1);
        assert_eq!(p.hidden_below(), 4);
    }

    #[test]
    fn shrinking_the_window_keeps_selection_visible() {
        let mut p = numbered(30).with_max_visible(20);
        p.select_last();
        let p = p.with_max_visible(3);
        assert!(p.visible().iter().any(|r| r.selected));
    }

    #[test]
    fn push_str_appends_and_filters() {
        let mut p = picker(&["alpha", "beta"]);
        p.push_str("al");
        p.push_str("p");
        assert_eq!(p.query(), "alp");
        assert_eq!(order(&p), vec![0]);
    }

    #[test]
    fn push_str_drops_control_characters() {
        let mut p = picker(&["alpha"]);
        p.push_str("a\x1b[31m\tb\r\nc\u{7f}\u{0}");
        assert_eq!(p.query(), "a[31mbc");
        p.set_query("x\ny");
        assert_eq!(p.query(), "xy");
    }

    #[test]
    fn query_is_limited_to_256_chars() {
        let mut p = picker(&["alpha"]);
        p.push_str(&"é".repeat(300));
        assert_eq!(p.query().chars().count(), 256);
        p.push_str("more");
        assert_eq!(p.query().chars().count(), 256);
        p.pop_char();
        assert_eq!(p.query().chars().count(), 255);
        p.push_str("zz");
        assert_eq!(p.query().chars().count(), 256);
        p.set_query(&"a".repeat(1000));
        assert_eq!(p.query().chars().count(), 256);
    }

    #[test]
    fn pop_char_removes_whole_chars() {
        let mut p = picker(&["alpha"]);
        p.pop_char();
        assert_eq!(p.query(), "");
        p.push_str("aé");
        p.pop_char();
        assert_eq!(p.query(), "a");
        p.pop_char();
        p.pop_char();
        assert_eq!(p.query(), "");
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn delete_word_removes_trailing_space_then_last_word() {
        let mut p = picker(&["alpha"]);
        p.set_query("git status");
        p.delete_word();
        assert_eq!(p.query(), "git ");
        p.delete_word();
        assert_eq!(p.query(), "");
        p.delete_word();
        assert_eq!(p.query(), "");

        p.set_query("one two   ");
        p.delete_word();
        assert_eq!(p.query(), "one ");
        p.set_query("héllo wörld");
        p.delete_word();
        assert_eq!(p.query(), "héllo ");
        p.set_query("  ");
        p.delete_word();
        assert_eq!(p.query(), "");
    }

    #[test]
    fn delete_word_refilters() {
        let mut p = picker(&["alpha", "beta"]);
        p.set_query("alpha zzz");
        assert!(p.is_empty());
        p.delete_word();
        assert_eq!(p.query(), "alpha ");
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn clear_query_restores_all_items() {
        let mut p = picker(&["alpha", "beta"]);
        p.set_query("alp");
        assert_eq!(p.len(), 1);
        p.clear_query();
        assert_eq!(p.query(), "");
        assert_eq!(p.len(), 2);
        assert_eq!(p.selected_index(), Some(0));
    }

    #[test]
    fn prefix_mode_matches_word_starts_only() {
        let mut p =
            picker(&["git status", "digit", "fooBar", "src/main.rs"]).with_mode(FilterMode::Prefix);
        p.set_query("git");
        assert_eq!(order(&p), vec![0]);
        p.set_query("st");
        assert_eq!(order(&p), vec![0]);
        p.set_query("bar");
        assert_eq!(order(&p), vec![2]);
        p.set_query("main");
        assert_eq!(order(&p), vec![3]);
        p.set_query("src/ma");
        assert_eq!(order(&p), vec![3]);
        p.set_query("it");
        assert!(p.is_empty());
    }

    #[test]
    fn prefix_mode_is_case_insensitive_keeps_order_and_highlights() {
        let mut p = picker(&["Open File", "open folder", "reopen"]).with_mode(FilterMode::Prefix);
        p.set_query("OPEN");
        assert_eq!(order(&p), vec![0, 1]);
        p.set_query("o f");
        assert_eq!(order(&p), vec![0, 1]);
        assert_eq!(p.visible()[0].matches, &[0, 5]);
        p.set_query("fo");
        assert_eq!(order(&p), vec![1]);
        assert_eq!(p.visible()[0].matches, &[5, 6]);
    }

    #[test]
    fn prefix_mode_requires_every_word() {
        let mut p = picker(&["git status", "git stash"]).with_mode(FilterMode::Prefix);
        p.set_query("git sta");
        assert_eq!(p.len(), 2);
        p.set_query("git stat");
        assert_eq!(order(&p), vec![0]);
        p.set_query("stat git");
        assert_eq!(order(&p), vec![0]);
        p.set_query("git x");
        assert!(p.is_empty());
    }

    #[test]
    fn with_mode_refilters_existing_query() {
        let mut p = picker(&["git status"]);
        p.set_query("gts");
        assert_eq!(p.len(), 1);
        let p = p.with_mode(FilterMode::Prefix);
        assert!(p.is_empty());
    }

    #[test]
    fn items_accessor_exposes_original_items() {
        let p = picker(&["a", "b"]);
        assert_eq!(p.items().len(), 2);
        assert_eq!(p.items()[1].label, "b");
    }

    #[test]
    fn item_builders_set_fields() {
        let item = Item::new("x", 5)
            .with_detail("Cmd+X")
            .disabled()
            .separated();
        assert_eq!(item.label, "x");
        assert_eq!(item.detail, "Cmd+X");
        assert_eq!(item.value, 5);
        assert!(!item.enabled);
        assert!(item.separator_before);
        let plain = Item::new(String::from("y"), ());
        assert!(plain.enabled && !plain.separator_before && plain.detail.is_empty());
    }

    fn toast_texts(t: &Toasts, now: Instant) -> Vec<&str> {
        t.visible(now).iter().map(|t| t.text.as_str()).collect()
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn toast_push_and_visible_oldest_first() {
        let now = Instant::now();
        let mut t = Toasts::new();
        assert!(t.is_empty());
        t.push("one", ToastKind::Info, now, SECOND);
        t.push("two", ToastKind::Error, now, SECOND);
        assert!(!t.is_empty());
        assert_eq!(toast_texts(&t, now), vec!["one", "two"]);
        assert_eq!(t.visible(now)[1].kind, ToastKind::Error);
        assert_eq!(t.visible(now)[0].expires, now + SECOND);
    }

    #[test]
    fn toast_duplicate_is_refreshed_and_moved_to_back() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("a", ToastKind::Info, now, SECOND);
        t.push("b", ToastKind::Info, now, SECOND);
        let later = now + Duration::from_millis(500);
        t.push("a", ToastKind::Info, later, SECOND);
        assert_eq!(toast_texts(&t, later), vec!["b", "a"]);
        assert_eq!(t.visible(later)[1].expires, later + SECOND);
    }

    #[test]
    fn toast_same_text_different_kind_is_not_a_duplicate() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("saved", ToastKind::Info, now, SECOND);
        t.push("saved", ToastKind::Success, now, SECOND);
        assert_eq!(t.visible(now).len(), 2);
    }

    #[test]
    fn toast_percentages_replace_the_previous_reading() {
        let mut toasts = Toasts::new();
        let now = Instant::now();
        for text in ["Opacity 93%", "job 1 done", "job 2 done", "Opacity 87%"] {
            toasts.push(text, ToastKind::Info, now, Duration::from_secs(3));
        }
        let shown: Vec<_> = toasts.visible(now).iter().map(|t| t.text.clone()).collect();
        assert_eq!(shown, ["job 1 done", "job 2 done", "Opacity 87%"]);
    }

    #[test]
    fn toast_queue_keeps_at_most_four() {
        let now = Instant::now();
        let mut t = Toasts::new();
        for i in 0..6 {
            t.push(format!("m{i}"), ToastKind::Info, now, SECOND);
        }
        assert_eq!(toast_texts(&t, now), vec!["m2", "m3", "m4", "m5"]);
    }

    #[test]
    fn toast_refresh_does_not_grow_past_cap() {
        let now = Instant::now();
        let mut t = Toasts::new();
        for i in 0..4 {
            t.push(format!("m{i}"), ToastKind::Info, now, SECOND);
        }
        t.push("m0", ToastKind::Info, now, SECOND);
        assert_eq!(toast_texts(&t, now), vec!["m1", "m2", "m3", "m0"]);
    }

    #[test]
    fn toast_expiry_and_prune() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("short", ToastKind::Info, now, SECOND);
        t.push("long", ToastKind::Warning, now, SECOND * 5);
        assert!(!t.prune(now));
        let after = now + SECOND * 2;
        assert_eq!(toast_texts(&t, after), vec!["long"]);
        assert!(t.prune(after));
        assert!(!t.prune(after));
        assert_eq!(toast_texts(&t, now), vec!["long"]);
        assert!(t.prune(now + SECOND * 5));
        assert!(t.is_empty());
    }

    #[test]
    fn toast_expires_exactly_at_deadline() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("x", ToastKind::Info, now, SECOND);
        assert_eq!(t.visible(now + SECOND - Duration::from_millis(1)).len(), 1);
        assert!(t.visible(now + SECOND).is_empty());
    }

    #[test]
    fn toast_text_is_truncated_and_sanitized() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("é".repeat(500), ToastKind::Info, now, SECOND);
        assert_eq!(t.visible(now)[0].text.chars().count(), 200);
        t.push("a\x1b[0m\nb\tc", ToastKind::Info, now, SECOND);
        assert_eq!(t.visible(now)[1].text, "a [0m b c");
    }

    #[test]
    fn toast_blank_text_is_ignored() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("", ToastKind::Info, now, SECOND);
        t.push(" \n\t", ToastKind::Info, now, SECOND);
        assert!(t.is_empty());
    }

    #[test]
    fn toast_next_deadline_is_earliest_expiry() {
        let now = Instant::now();
        let mut t = Toasts::new();
        assert_eq!(t.next_deadline(), None);
        t.push("a", ToastKind::Info, now, SECOND * 3);
        t.push("b", ToastKind::Info, now, SECOND);
        t.push("c", ToastKind::Info, now, SECOND * 2);
        assert_eq!(t.next_deadline(), Some(now + SECOND));
        t.prune(now + SECOND);
        assert_eq!(t.next_deadline(), Some(now + SECOND * 2));
    }

    #[test]
    fn toast_clear_empties_queue() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("a", ToastKind::Info, now, SECOND);
        t.clear();
        assert!(t.is_empty());
        assert_eq!(t.next_deadline(), None);
    }

    #[test]
    fn toast_huge_duration_does_not_panic() {
        let now = Instant::now();
        let mut t = Toasts::new();
        t.push("forever", ToastKind::Info, now, Duration::MAX);
        assert_eq!(t.visible(now).len(), 1);
    }
}
