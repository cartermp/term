//! Pure text analysis over one logical terminal line (`&[char]`, one element per cell).
//!
//! Powers double-click word / smart selection, quick-select hint scanning and Cmd+click on file
//! paths with `:line:col`. A `'\0'` cell is empty or the continuation half of a double-width
//! character. All indexes refer to the original cell slice, including `'\0'` cells.

use std::cmp::Reverse;
use std::collections::HashSet;

const MAX_LABELS: usize = 100_000;
const MAX_PATH_ATTEMPTS_PER_CHUNK: usize = 16;

const URL_SCHEMES: [&str; 8] = [
    "http://", "https://", "ftp://", "file://", "ssh://", "git://", "ws://", "wss://",
];

const KNOWN_EXTENSIONS: [&str; 47] = [
    "rs", "py", "js", "ts", "tsx", "jsx", "mjs", "cjs", "go", "rb", "java", "kt", "swift", "c",
    "h", "cc", "cpp", "hpp", "m", "mm", "cs", "php", "lua", "sh", "zsh", "bash", "fish", "md",
    "txt", "toml", "json", "yaml", "yml", "lock", "html", "css", "scss", "sql", "xml", "log",
    "conf", "cfg", "ini", "csv", "proto", "gradle", "plist",
];

/// Characters that make up a "word" for double-click selection.
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c,
            '_' | '-' | '.' | '/' | '~' | '+' | '@' | '%' | '\\' | '='
        )
}

fn is_content(c: char) -> bool {
    !matches!(c, ' ' | '\t' | '\0')
}

/// The character a cell belongs to: a `'\0'` right after a content character continues it.
fn effective_char(line: &[char], i: usize) -> char {
    if line[i] == '\0' && i > 0 && is_content(line[i - 1]) {
        line[i - 1]
    } else {
        line[i]
    }
}

fn is_blank_cell(line: &[char], i: usize) -> bool {
    matches!(effective_char(line, i), ' ' | '\t' | '\0')
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Other(char),
}

fn class_of(c: char) -> Class {
    if is_word_char(c) {
        Class::Word
    } else if matches!(c, ' ' | '\t' | '\0') {
        Class::Space
    } else {
        Class::Other(c)
    }
}

/// Range `(start, end_exclusive)` of the "word" at `idx`.
///
/// Words are runs of [`is_word_char`] characters, whitespace runs, or runs of one repeated other
/// character. A trailing `.` that ends a word run is excluded (`foo.` selects `foo`) unless
/// `idx` is on it.
pub fn word_range(line: &[char], idx: usize) -> Option<(usize, usize)> {
    if idx >= line.len() {
        return None;
    }
    let class = class_of(effective_char(line, idx));
    let mut start = idx;
    while start > 0 && class_of(effective_char(line, start - 1)) == class {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < line.len() && class_of(effective_char(line, end)) == class {
        end += 1;
    }
    if class == Class::Word {
        let trimmed = trim_trailing_punctuation(line, start, end);
        if trimmed > start && idx < trimmed {
            end = trimmed;
        }
    }
    Some((start, end))
}

fn trim_trailing_punctuation(line: &[char], start: usize, end: usize) -> usize {
    let mut t = end;
    while t > start {
        let lead = if line[t - 1] == '\0' && t - 1 > start {
            t - 2
        } else {
            t - 1
        };
        if matches!(line[lead], '.' | ',' | ':' | ';') {
            t = lead;
        } else {
            break;
        }
    }
    t
}

/// Smart selection: the hint covering `idx`, else the quote/bracket-delimited content around
/// `idx` (no whitespace inside), else [`word_range`].
pub fn smart_range(line: &[char], idx: usize) -> Option<(usize, usize)> {
    if idx >= line.len() {
        return None;
    }
    let lookup = if line[idx] == '\0' && idx > 0 && is_content(line[idx - 1]) {
        idx - 1
    } else {
        idx
    };
    if let Some(hint) = scan_hints(line)
        .into_iter()
        .find(|h| h.start <= lookup && lookup < h.end)
    {
        return Some((hint.start, hint.end));
    }
    if let Some(range) = delimited_content(line, idx) {
        return Some(range);
    }
    word_range(line, idx)
}

/// Innermost quote/bracket pair strictly around `idx` within its whitespace-free region.
fn delimited_content(line: &[char], idx: usize) -> Option<(usize, usize)> {
    if is_blank_cell(line, idx) {
        return None;
    }
    let mut region_start = idx;
    while region_start > 0 && !is_blank_cell(line, region_start - 1) {
        region_start -= 1;
    }
    let mut region_end = idx + 1;
    while region_end < line.len() && !is_blank_cell(line, region_end) {
        region_end += 1;
    }

    let mut best: Option<(usize, usize)> = None;
    for (open, close) in [
        ('(', ')'),
        ('[', ']'),
        ('<', '>'),
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
    ] {
        let pair = if open == close {
            enclosing_quotes(line, region_start, region_end, idx, open)
        } else {
            enclosing_brackets(line, region_start, region_end, idx, open, close)
        };
        if let Some((l, r)) = pair
            && r - l > 1
            && best.is_none_or(|(bl, br)| r - l < br - bl)
        {
            best = Some((l, r));
        }
    }
    best.map(|(l, r)| (l + 1, r))
}

fn enclosing_quotes(
    line: &[char],
    region_start: usize,
    region_end: usize,
    idx: usize,
    quote: char,
) -> Option<(usize, usize)> {
    if line[idx] == quote {
        return None;
    }
    let l = (region_start..idx).rev().find(|&p| line[p] == quote)?;
    let r = (idx + 1..region_end).find(|&p| line[p] == quote)?;
    Some((l, r))
}

fn enclosing_brackets(
    line: &[char],
    region_start: usize,
    region_end: usize,
    idx: usize,
    open: char,
    close: char,
) -> Option<(usize, usize)> {
    // `idx` itself counts as a bracket of the pair it belongs to, never as content of it.
    let mut depth = usize::from(line[idx] == close);
    let mut left = None;
    for p in (region_start..idx).rev() {
        if line[p] == close {
            depth += 1;
        } else if line[p] == open {
            if depth == 0 {
                left = Some(p);
                break;
            }
            depth -= 1;
        }
    }
    let left = left?;
    let mut depth = usize::from(line[idx] == open);
    for (p, &ch) in line.iter().enumerate().take(region_end).skip(idx + 1) {
        if ch == open {
            depth += 1;
        } else if ch == close {
            if depth == 0 {
                return Some((left, p));
            }
            depth -= 1;
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HintKind {
    Url,
    Path,
    Email,
    Uuid,
    GitHash,
    Ipv4,
}

impl HintKind {
    fn rank(self) -> u8 {
        match self {
            HintKind::Url => 0,
            HintKind::Path => 1,
            HintKind::Email => 2,
            HintKind::Uuid => 3,
            HintKind::GitHash => 4,
            HintKind::Ipv4 => 5,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub start: usize,
    /// Exclusive cell index.
    pub end: usize,
    pub kind: HintKind,
    /// The chars of the range with `'\0'` removed.
    pub text: String,
}

pub fn hints_overlap(a: &Hint, b: &Hint) -> bool {
    a.start < b.end && b.start < a.end
}

struct Candidate {
    start: usize,
    end: usize,
    kind: HintKind,
}

/// The line without wide-character continuation cells, plus a map back to cell indexes.
struct Compact {
    chars: Vec<char>,
    cell_start: Vec<usize>,
    cell_end: Vec<usize>,
}

/// A `'\0'` right after a non-ASCII character is the second half of a wide character and is
/// folded into it; any other `'\0'` stays in the stream as a separator.
fn compact(line: &[char]) -> Compact {
    let mut out = Compact {
        chars: Vec::with_capacity(line.len()),
        cell_start: Vec::with_capacity(line.len()),
        cell_end: Vec::with_capacity(line.len()),
    };
    for (i, &ch) in line.iter().enumerate() {
        if ch == '\0' && i > 0 && line[i - 1] != '\0' && !line[i - 1].is_ascii() {
            let last = out.cell_end.len() - 1;
            out.cell_end[last] = i + 1;
            continue;
        }
        out.chars.push(ch);
        out.cell_start.push(i);
        out.cell_end.push(i + 1);
    }
    out
}

fn scan_quoted_files(c: &[char], exists: &impl Fn(&str) -> bool, out: &mut Vec<Candidate>) {
    for quote in ['"', '\'', '`'] {
        let mut open = None;
        for (i, _) in c.iter().enumerate().filter(|(_, ch)| **ch == quote) {
            let Some(start) = open.replace(i) else {
                continue;
            };
            let name: String = c[start + 1..i].iter().collect();
            if name.contains(' ') && exists(&parse_path_ref(&name).path) {
                out.push(Candidate {
                    start: start + 1,
                    end: i,
                    kind: HintKind::Path,
                });
                open = None;
            }
        }
    }
}

/// Text around cell `index` that may name a file even though it does not look
/// like a path: a quoted string first, then the blank-delimited token. Each is
/// `(start, end, text)` in cells; callers must check that the file exists.
pub fn file_candidates(line: &[char], index: usize) -> Vec<(usize, usize, String)> {
    if index >= line.len() || (is_blank_cell(line, index) && line[index] == '\0') {
        return Vec::new();
    }
    let text = |start: usize, end: usize| -> String {
        line[start..end].iter().filter(|c| **c != '\0').collect()
    };
    let mut out = Vec::new();
    for quote in ['"', '\'', '`'] {
        let mut open = None;
        for (i, &c) in line.iter().enumerate() {
            if c != quote {
                continue;
            }
            match open.take() {
                None => open = Some(i),
                Some(start) if start < index && index < i => {
                    out.push((start + 1, i, text(start + 1, i)));
                }
                Some(_) => {}
            }
        }
    }
    if !is_blank_cell(line, index) {
        let mut start = index;
        while start > 0 && !is_blank_cell(line, start - 1) {
            start -= 1;
        }
        let mut end = index + 1;
        while end < line.len() && !is_blank_cell(line, end) {
            end += 1;
        }
        out.push((start, end, text(start, end)));
    }
    // `.` and `..` always exist; linking them would only be noise.
    out.retain(|(_, _, name)| name.chars().any(|c| !matches!(c, '.' | '/' | ' ')));
    out
}

/// Split cells `start..end` of a soft-wrapped line into `(row, col0, col1)`
/// pieces, with the line's first row at `first_row`.
pub fn row_spans(
    first_row: usize,
    start: usize,
    end: usize,
    cols: usize,
) -> Vec<(usize, usize, usize)> {
    let cols = cols.max(1);
    let mut out = Vec::new();
    let mut at = start;
    while at < end {
        let stop = ((at / cols + 1) * cols).min(end);
        let row_start = at / cols * cols;
        out.push((first_row + at / cols, at - row_start, stop - row_start));
        at = stop;
    }
    out
}

/// All non-overlapping hints, left to right.
///
/// Overlaps resolve by priority URL > path > email > UUID > git hash > IPv4, then longer first.
pub fn scan_hints(line: &[char]) -> Vec<Hint> {
    scan_hints_with(line, &|_| false)
}

/// [`scan_hints`], also treating quoted names with spaces as paths when
/// `exists` says the file is there.
pub fn scan_hints_with(line: &[char], exists: &impl Fn(&str) -> bool) -> Vec<Hint> {
    if line.is_empty() {
        return Vec::new();
    }
    let cells = compact(line);
    let c = &cells.chars;
    let mut candidates = Vec::new();
    scan_urls(c, &mut candidates);
    scan_paths(c, &mut candidates);
    scan_quoted_files(c, exists, &mut candidates);
    scan_emails(c, &mut candidates);
    scan_uuids(c, &mut candidates);
    scan_git_hashes(c, &mut candidates);
    scan_ipv4(c, &mut candidates);

    candidates.sort_by_key(|k| (k.kind.rank(), Reverse(k.end - k.start), k.start));
    let mut taken = vec![false; c.len()];
    let mut accepted: Vec<&Candidate> = Vec::new();
    for cand in &candidates {
        if taken[cand.start..cand.end].iter().any(|&t| t) {
            continue;
        }
        taken[cand.start..cand.end].fill(true);
        accepted.push(cand);
    }
    accepted.sort_by_key(|k| k.start);
    accepted
        .into_iter()
        .map(|k| Hint {
            start: cells.cell_start[k.start],
            end: cells.cell_end[k.end - 1],
            kind: k.kind,
            text: c[k.start..k.end].iter().collect(),
        })
        .collect()
}

fn starts_with_ignore_case(c: &[char], pattern: &str) -> bool {
    c.len() >= pattern.len()
        && pattern
            .chars()
            .zip(c)
            .all(|(p, &x)| p == x.to_ascii_lowercase())
}

fn is_url_terminator(c: char) -> bool {
    c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '`' | '<' | '>')
}

fn scan_urls(c: &[char], out: &mut Vec<Candidate>) {
    let n = c.len();
    let mut i = 0;
    while i < n {
        if c[i].is_ascii_alphabetic() && (i == 0 || !c[i - 1].is_alphanumeric()) {
            let scheme = URL_SCHEMES
                .iter()
                .find(|s| starts_with_ignore_case(&c[i..], s));
            if let Some(scheme) = scheme {
                let body_start = i + scheme.len();
                let mut j = body_start;
                while j < n && !is_url_terminator(c[j]) {
                    j += 1;
                }
                let end = trim_url_end(c, body_start, j);
                if end > body_start {
                    out.push(Candidate {
                        start: i,
                        end,
                        kind: HintKind::Url,
                    });
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
}

/// Strips trailing punctuation and closing brackets that have no opener inside the URL.
fn trim_url_end(c: &[char], min_end: usize, mut end: usize) -> usize {
    let mut opens = [0usize; 3];
    let mut closes = [0usize; 3];
    for &ch in &c[min_end..end] {
        match ch {
            '(' => opens[0] += 1,
            '[' => opens[1] += 1,
            '{' => opens[2] += 1,
            ')' => closes[0] += 1,
            ']' => closes[1] += 1,
            '}' => closes[2] += 1,
            _ => {}
        }
    }
    while end > min_end {
        let ch = c[end - 1];
        if matches!(ch, '.' | ',' | ':' | ';' | '!' | '?' | '\'' | '"') {
            end -= 1;
            continue;
        }
        let kind = match ch {
            ')' => 0,
            ']' => 1,
            '}' => 2,
            _ => break,
        };
        if closes[kind] > opens[kind] {
            closes[kind] -= 1;
            end -= 1;
        } else {
            break;
        }
    }
    end
}

fn is_path_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c,
            '_' | '-'
                | '.'
                | '+'
                | '@'
                | '%'
                | ','
                | '#'
                | '$'
                | '~'
                | '/'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
        )
}

fn digits_end(c: &[char], from: usize, limit: usize) -> usize {
    let mut p = from;
    while p < limit && c[p].is_ascii_digit() {
        p += 1;
    }
    p
}

fn scan_paths(c: &[char], out: &mut Vec<Candidate>) {
    let n = c.len();
    let mut i = 0;
    while i < n {
        if !is_path_char(c[i]) {
            i += 1;
            continue;
        }
        let chunk_start = i;
        while i < n && is_path_char(c[i]) {
            i += 1;
        }
        scan_path_chunk(c, chunk_start, i, out);
    }
}

/// Finds paths in one maximal run of path characters. Unbalanced brackets split the run, so
/// `[text](src/a.rs)` yields `src/a.rs`; attempts are capped to keep the scan linear.
fn scan_path_chunk(c: &[char], chunk_start: usize, chunk_end: usize, out: &mut Vec<Candidate>) {
    let mut from = chunk_start;
    for _ in 0..MAX_PATH_ATTEMPTS_PER_CHUNK {
        let (found, resume) = scan_path_at(c, chunk_start, from, chunk_end);
        if let Some((start, end)) = found {
            out.push(Candidate {
                start,
                end,
                kind: HintKind::Path,
            });
        }
        match resume {
            Some(r) if r < chunk_end => from = r,
            _ => break,
        }
    }
}

type PathAttempt = (Option<(usize, usize)>, Option<usize>);

fn scan_path_at(c: &[char], chunk_start: usize, from: usize, chunk_end: usize) -> PathAttempt {
    let mut s = from;
    while s < chunk_end && matches!(c[s], '(' | '[' | '{' | ',') {
        s += 1;
    }
    if s >= chunk_end {
        return (None, None);
    }
    if c[s] == '/' {
        let after_colon = s == chunk_start && chunk_start > 0 && c[chunk_start - 1] == ':';
        if s + 1 >= chunk_end || c[s + 1] == '/' || after_colon {
            return (None, None);
        }
    }

    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut stop = chunk_end;
    let mut location_end = None;
    let mut broke = false;
    let mut j = s;
    while j < chunk_end {
        let ch = c[j];
        match ch {
            '(' | '[' | '{' => {
                let location = if ch == '(' && stack.is_empty() {
                    paren_location(c, j, chunk_end)
                } else {
                    None
                };
                if let Some(e) = location {
                    stop = j;
                    location_end = Some(e);
                    break;
                }
                stack.push((ch, j));
            }
            ')' | ']' | '}' => {
                let want = match ch {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if stack.last().is_some_and(|&(o, _)| o == want) {
                    stack.pop();
                } else {
                    stop = j;
                    broke = true;
                    break;
                }
            }
            _ => {}
        }
        j += 1;
    }

    let mut resume = if broke { Some(stop + 1) } else { None };
    if let Some(&(_, pos)) = stack.first() {
        stop = pos;
        resume = Some(pos + 1);
    }

    let natural_end = stop;
    let mut end = stop;
    // A final `.` or `..` segment (`../..`) is a real component, not trailing punctuation.
    let seg_start = c[s..end]
        .iter()
        .rposition(|&ch| ch == '/')
        .map_or(s, |p| s + p + 1);
    let keep_dots = end - seg_start <= 2 && c[seg_start..end].iter().all(|&ch| ch == '.');
    while end > s {
        let strip = match c[end - 1] {
            ',' => true,
            '.' => !keep_dots,
            _ => false,
        };
        if !strip {
            break;
        }
        end -= 1;
    }
    if !is_valid_path_core(&c[s..end]) {
        return (None, resume);
    }

    let mut full_end = end;
    if end == natural_end {
        if let Some(e) = location_end {
            full_end = e;
        } else if natural_end == chunk_end
            && chunk_end < c.len()
            && c[chunk_end] == ':'
            && let Some(e) = colon_location(c, chunk_end)
        {
            full_end = e;
        }
    }
    (Some((s, full_end)), resume)
}

/// `(12)` or `(12,3)` ending the chunk (optionally followed by `.`/`,`); returns the end.
fn paren_location(c: &[char], open: usize, chunk_end: usize) -> Option<usize> {
    let d1 = digits_end(c, open + 1, chunk_end);
    if d1 == open + 1 {
        return None;
    }
    let mut p = d1;
    if p < chunk_end && c[p] == ',' {
        let d2 = digits_end(c, p + 1, chunk_end);
        if d2 == p + 1 {
            return None;
        }
        p = d2;
    }
    if p < chunk_end && c[p] == ')' {
        p += 1;
    } else {
        return None;
    }
    c[p..chunk_end]
        .iter()
        .all(|&x| matches!(x, '.' | ','))
        .then_some(p)
}

/// `:12` or `:12:3` starting at `at`; returns the end.
fn colon_location(c: &[char], at: usize) -> Option<usize> {
    let n = c.len();
    let mut end = None;
    let mut p = at;
    for _ in 0..2 {
        if p >= n || c[p] != ':' {
            break;
        }
        let q = digits_end(c, p + 1, n);
        if q == p + 1 || (q < n && (c[q].is_alphanumeric() || c[q] == '_')) {
            break;
        }
        end = Some(q);
        p = q;
    }
    end
}

fn is_valid_path_core(core: &[char]) -> bool {
    if core.len() < 2 {
        return false;
    }
    if core[0] == '/' {
        return core[1] != '/' && core.iter().any(|ch| ch.is_alphanumeric());
    }
    let segments = core
        .split(|&ch| ch == '/')
        .filter(|s| !s.is_empty())
        .count();
    if segments >= 2 {
        // Plain `1/2` or `12/25/2024` are not paths.
        let anchored = core.starts_with(&['.', '/'])
            || core.starts_with(&['.', '.', '/'])
            || core.starts_with(&['~', '/']);
        return anchored || core.iter().any(|ch| ch.is_alphabetic());
    }
    if core.contains(&'/') || core.contains(&'@') {
        return false;
    }
    has_known_extension(core)
}

fn has_known_extension(core: &[char]) -> bool {
    let base_end = core.iter().position(|&ch| ch == '#').unwrap_or(core.len());
    let base = &core[..base_end];
    let Some(dot) = base.iter().rposition(|&ch| ch == '.') else {
        return false;
    };
    if dot == 0 || !base[..dot].iter().any(|ch| ch.is_alphanumeric()) {
        return false;
    }
    let ext: String = base[dot + 1..]
        .iter()
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    KNOWN_EXTENSIONS.contains(&ext.as_str())
}

fn is_email_local_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn scan_emails(c: &[char], out: &mut Vec<Candidate>) {
    let n = c.len();
    for (at, &ch) in c.iter().enumerate() {
        if ch != '@' {
            continue;
        }
        let mut start = at;
        while start > 0 && is_email_local_char(c[start - 1]) {
            start -= 1;
        }
        while start < at && !(c[start].is_ascii_alphanumeric() || c[start] == '_') {
            start += 1;
        }
        if start == at {
            continue;
        }
        let mut end = at + 1;
        while end < n && (c[end].is_ascii_alphanumeric() || matches!(c[end], '-' | '.')) {
            end += 1;
        }
        while end > at + 1 && matches!(c[end - 1], '.' | '-') {
            end -= 1;
        }
        if is_valid_domain(&c[at + 1..end]) {
            out.push(Candidate {
                start,
                end,
                kind: HintKind::Email,
            });
        }
    }
}

fn is_valid_domain(domain: &[char]) -> bool {
    let labels: Vec<&[char]> = domain.split(|&ch| ch == '.').collect();
    if labels.len() < 2 {
        return false;
    }
    let labels_ok = labels.iter().all(|l| {
        !l.is_empty()
            && l[0].is_ascii_alphanumeric()
            && l[l.len() - 1].is_ascii_alphanumeric()
            && l.iter().all(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
    });
    let tld = labels[labels.len() - 1];
    labels_ok && tld.len() >= 2 && tld.iter().all(|ch| ch.is_ascii_alphabetic())
}

fn blocks_token(c: char) -> bool {
    c.is_alphanumeric() || c == '-'
}

fn scan_uuids(c: &[char], out: &mut Vec<Candidate>) {
    let n = c.len();
    let mut i = 0;
    while i + 36 <= n {
        let bounded_before = i == 0 || !blocks_token(c[i - 1]);
        if bounded_before && is_uuid_at(&c[i..i + 36]) && (i + 36 == n || !blocks_token(c[i + 36]))
        {
            out.push(Candidate {
                start: i,
                end: i + 36,
                kind: HintKind::Uuid,
            });
            i += 36;
        } else {
            i += 1;
        }
    }
}

fn is_uuid_at(w: &[char]) -> bool {
    w.iter().enumerate().all(|(k, ch)| {
        if matches!(k, 8 | 13 | 18 | 23) {
            *ch == '-'
        } else {
            ch.is_ascii_hexdigit()
        }
    })
}

/// Whether a `.` next to a run continues into a longer dotted token (`abc1234.txt`).
fn dot_continues(c: &[char], dot: usize, beyond: Option<usize>) -> bool {
    c[dot] == '.' && beyond.is_some_and(|b| c[b].is_alphanumeric())
}

fn scan_git_hashes(c: &[char], out: &mut Vec<Candidate>) {
    let n = c.len();
    let mut i = 0;
    while i < n {
        if !c[i].is_ascii_hexdigit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && c[i].is_ascii_hexdigit() {
            i += 1;
        }
        let run = &c[start..i];
        if !(7..=40).contains(&run.len()) || run.iter().any(|ch| ch.is_ascii_uppercase()) {
            continue;
        }
        let has_digit = run.iter().any(|ch| ch.is_ascii_digit());
        let has_letter = run.iter().any(|ch| ch.is_ascii_lowercase());
        // All-letter runs (`deadbeef`) are accepted from 8 characters on.
        if !has_letter || !(has_digit || run.len() >= 8) {
            continue;
        }
        let before_ok = start == 0
            || !(blocks_token(c[start - 1])
                || c[start - 1] == '_'
                || dot_continues(c, start - 1, start.checked_sub(2)));
        let after_ok = i == n
            || !(blocks_token(c[i])
                || c[i] == '_'
                || dot_continues(c, i, (i + 1 < n).then_some(i + 1)));
        if before_ok && after_ok {
            out.push(Candidate {
                start,
                end: i,
                kind: HintKind::GitHash,
            });
        }
    }
}

fn is_ip_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn scan_ipv4(c: &[char], out: &mut Vec<Candidate>) {
    let n = c.len();
    let mut i = 0;
    while i < n {
        if c[i].is_ascii_digit()
            && ip_start_ok(c, i)
            && let Some(end) = parse_ipv4(c, i)
        {
            out.push(Candidate {
                start: i,
                end,
                kind: HintKind::Ipv4,
            });
            i = end;
            continue;
        }
        i += 1;
    }
}

fn ip_start_ok(c: &[char], i: usize) -> bool {
    i == 0 || !(is_ip_word_char(c[i - 1]) || dot_continues(c, i - 1, i.checked_sub(2)))
}

fn ip_end_ok(c: &[char], e: usize) -> bool {
    e == c.len()
        || !(is_ip_word_char(c[e]) || dot_continues(c, e, (e + 1 < c.len()).then_some(e + 1)))
}

fn parse_ipv4(c: &[char], start: usize) -> Option<usize> {
    let n = c.len();
    let mut p = start;
    for octet in 0..4 {
        let digits_start = p;
        let digits_stop = digits_end(c, p, n);
        let len = digits_stop - digits_start;
        if len == 0 || len > 3 {
            return None;
        }
        let value: u32 = c[digits_start..digits_stop]
            .iter()
            .fold(0, |acc, d| acc * 10 + d.to_digit(10).unwrap_or(0));
        if value > 255 {
            return None;
        }
        p = digits_stop;
        if octet < 3 {
            if p < n && c[p] == '.' {
                p += 1;
            } else {
                return None;
            }
        }
    }
    if p < n && c[p] == ':' {
        let port_stop = digits_end(c, p + 1, n);
        let len = port_stop - (p + 1);
        if (1..=5).contains(&len) && !(port_stop < n && is_ip_word_char(c[port_stop])) {
            let port: u32 = c[p + 1..port_stop]
                .iter()
                .fold(0, |acc, d| acc * 10 + d.to_digit(10).unwrap_or(0));
            if (1..=65535).contains(&port) && ip_end_ok(c, port_stop) {
                return Some(port_stop);
            }
        }
    }
    ip_end_ok(c, p).then_some(p)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathRef {
    pub path: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

/// Splits a path hint into path and location: `a.rs:12`, `a.rs:12:3`, `a.rs(12)`,
/// `a.rs(12,3)` and `a.rs#L12`. Surrounding quotes are stripped and `file://` URLs become
/// absolute (percent-decoded) paths.
pub fn parse_path_ref(text: &str) -> PathRef {
    let trimmed = text.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    let is_file_url = trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"));
    let body = if is_file_url {
        let rest = &trimmed[7..];
        match rest.find('/') {
            Some(i) => &rest[i..],
            None => rest,
        }
    } else {
        trimmed
    };

    let without_colon = body.strip_suffix(':').unwrap_or(body);
    let (path, line, col) = match split_location(without_colon) {
        (path, Some(line), col) => (path, Some(line), col),
        _ => (body, None, None),
    };
    let path = if is_file_url {
        percent_decode(path)
    } else {
        path.to_string()
    };
    PathRef { path, line, col }
}

fn parse_number(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn split_location(s: &str) -> (&str, Option<u32>, Option<u32>) {
    if let Some(pos) = s.rfind("#L")
        && let Some(line) = parse_number(&s[pos + 2..])
        && pos > 0
    {
        return (&s[..pos], Some(line), None);
    }
    if let Some(inner) = s.strip_suffix(')')
        && let Some(open) = inner.rfind('(')
    {
        let parts: Vec<&str> = inner[open + 1..].split(',').collect();
        let numbers: Vec<Option<u32>> = parts.iter().map(|p| parse_number(p)).collect();
        if open > 0 && (1..=2).contains(&numbers.len()) && numbers.iter().all(|n| n.is_some()) {
            return (
                &inner[..open],
                numbers[0],
                numbers.get(1).copied().flatten(),
            );
        }
    }
    if let Some((rest1, last)) = s.rsplit_once(':')
        && let Some(last) = parse_number(last)
    {
        if let Some((rest2, prev)) = rest1.rsplit_once(':')
            && let Some(line) = parse_number(prev)
            && !rest2.is_empty()
        {
            return (rest2, Some(line), Some(last));
        }
        if !rest1.is_empty() {
            return (rest1, Some(last), None);
        }
    }
    (s, None, None)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Prefix-free hint labels, all of the same length: the base-N expansion of each index over
/// `alphabet`. Duplicate alphabet characters are ignored and `count` is capped at 100 000.
/// Returns an empty list when no distinct labels can be built.
pub fn assign_labels(count: usize, alphabet: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let letters: Vec<char> = alphabet.chars().filter(|ch| seen.insert(*ch)).collect();
    let count = count.min(MAX_LABELS);
    if count == 0 || letters.is_empty() {
        return Vec::new();
    }
    let base = letters.len();
    let mut width = 1;
    let mut capacity = base;
    while capacity < count {
        if base == 1 {
            return Vec::new();
        }
        capacity = capacity.saturating_mul(base);
        width += 1;
    }
    (0..count)
        .map(|mut index| {
            let mut label = vec![letters[0]; width];
            for slot in label.iter_mut().rev() {
                *slot = letters[index % base];
                index /= base;
            }
            label.into_iter().collect()
        })
        .collect()
}

/// `(first_row, last_row)` (inclusive) of the logical line containing `row`, given per-row
/// "continues on the next row" flags.
pub fn logical_line_bounds(wrapped: &[bool], row: usize) -> (usize, usize) {
    if wrapped.is_empty() {
        return (0, 0);
    }
    let row = row.min(wrapped.len() - 1);
    let mut first = row;
    while first > 0 && wrapped[first - 1] {
        first -= 1;
    }
    let mut last = row;
    while last + 1 < wrapped.len() && wrapped[last] {
        last += 1;
    }
    (first, last)
}

fn is_shell_safe(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric()
            || matches!(c, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
    } else {
        // Combining marks appear in decomposed (NFD) macOS file names.
        c.is_alphanumeric() || matches!(c, '\u{300}'..='\u{36f}' | '\u{3099}' | '\u{309a}')
    }
}

/// Quotes a path for pasting into zsh/bash. Control characters force single quotes; otherwise
/// each unsafe character is backslash-escaped. A leading `=` is escaped too (zsh `=cmd`).
pub fn shell_quote(path: &str) -> String {
    if path.is_empty() {
        return "''".to_string();
    }
    if path.chars().any(char::is_control) {
        return format!("'{}'", path.replace('\'', "'\\''"));
    }
    let mut out = String::with_capacity(path.len() + 8);
    for (i, ch) in path.chars().enumerate() {
        if !is_shell_safe(ch) || (i == 0 && ch == '=') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::HintKind::*;
    use super::*;
    use std::time::Instant;

    fn cs(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn hints(s: &str) -> Vec<(HintKind, String)> {
        scan_hints(&cs(s))
            .into_iter()
            .map(|h| (h.kind, h.text))
            .collect()
    }

    fn texts(s: &str, kind: HintKind) -> Vec<String> {
        hints(s)
            .into_iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, t)| t)
            .collect()
    }

    fn single(s: &str) -> Option<(HintKind, String)> {
        let mut h = hints(s);
        assert!(h.len() <= 1, "expected at most one hint in {s:?}: {h:?}");
        h.pop()
    }

    fn word(s: &str, idx: usize) -> Option<String> {
        let line = cs(s);
        word_range(&line, idx).map(|(a, b)| line[a..b].iter().collect())
    }

    fn smart(s: &str, idx: usize) -> Option<String> {
        let line = cs(s);
        smart_range(&line, idx).map(|(a, b)| line[a..b].iter().collect())
    }

    #[test]
    fn file_candidates_cover_quoted_names_and_bare_tokens() {
        let line: Vec<char> = "ls 'my file.txt' Makefile ..".chars().collect();
        let names = |index| -> Vec<String> {
            file_candidates(&line, index)
                .into_iter()
                .map(|(_, _, name)| name)
                .collect()
        };
        assert_eq!(names(8), ["my file.txt", "file.txt'"]);
        assert_eq!(names(6), ["my file.txt"]);
        assert_eq!(names(18), ["Makefile"]);
        assert_eq!(file_candidates(&line, 18)[0].0, 17);
        assert!(names(27).is_empty());
        assert!(names(2).is_empty());
        assert!(names(500).is_empty());
    }

    #[test]
    fn row_spans_split_at_the_right_margin() {
        assert_eq!(row_spans(2, 4, 9, 10), [(2, 4, 9)]);
        assert_eq!(row_spans(2, 8, 23, 10), [(2, 8, 10), (3, 0, 10), (4, 0, 3)]);
        assert_eq!(row_spans(0, 5, 10, 10), [(0, 5, 10)]);
        assert!(row_spans(0, 5, 5, 10).is_empty());
    }

    #[test]
    fn word_chars() {
        for c in "aZ9_-./~+@%\\=éß日".chars() {
            assert!(is_word_char(c), "{c:?}");
        }
        for c in " \t\0:;,()[]{}<>\"'`*?!|&$#^".chars() {
            assert!(!is_word_char(c), "{c:?}");
        }
    }

    #[test]
    fn word_selects_path_and_identifiers() {
        assert_eq!(
            word("cd src/main.rs now", 5).as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(word("x foo-bar_baz y", 4).as_deref(), Some("foo-bar_baz"));
        assert_eq!(word("héllo wörld", 8).as_deref(), Some("wörld"));
    }

    #[test]
    fn word_whitespace_run() {
        assert_eq!(word_range(&cs("a   b"), 2), Some((1, 4)));
        assert_eq!(word_range(&cs("a \t b"), 1), Some((1, 4)));
    }

    #[test]
    fn word_other_runs_are_per_character() {
        assert_eq!(word_range(&cs("(( x"), 1), Some((0, 2)));
        assert_eq!(word_range(&cs("([a"), 0), Some((0, 1)));
        assert_eq!(word_range(&cs("([a"), 1), Some((1, 2)));
        assert_eq!(word_range(&cs("a::b"), 2), Some((1, 3)));
    }

    #[test]
    fn word_out_of_range() {
        assert_eq!(word_range(&[], 0), None);
        assert_eq!(word_range(&cs("abc"), 3), None);
        assert_eq!(word_range(&cs("abc"), usize::MAX), None);
    }

    #[test]
    fn word_trailing_punctuation() {
        assert_eq!(word("foo. bar", 1).as_deref(), Some("foo"));
        assert_eq!(word("foo.. bar", 0).as_deref(), Some("foo"));
        assert_eq!(word("foo. bar", 3).as_deref(), Some("foo."));
        assert_eq!(word("a... b", 0).as_deref(), Some("a"));
        assert_eq!(word("... b", 1).as_deref(), Some("..."));
        assert_eq!(word("a.b.", 0).as_deref(), Some("a.b"));
        assert_eq!(word("see src/a.rs.", 5).as_deref(), Some("src/a.rs"));
    }

    #[test]
    fn word_wide_char_continuation() {
        let line = cs("日\0本\0 x");
        assert_eq!(word_range(&line, 0), Some((0, 4)));
        assert_eq!(word_range(&line, 1), Some((0, 4)));
        assert_eq!(word_range(&line, 3), Some((0, 4)));
        assert_eq!(word_range(&line, 4), Some((4, 5)));
        assert_eq!(word_range(&line, 5), Some((5, 6)));
    }

    #[test]
    fn word_wide_other_run() {
        assert_eq!(word_range(&cs("（\0（\0x"), 2), Some((0, 4)));
    }

    #[test]
    fn word_standalone_nul_is_space() {
        let line = cs("a \0\0b");
        assert_eq!(word_range(&line, 2), Some((1, 4)));
        assert_eq!(word_range(&line, 3), Some((1, 4)));
        assert_eq!(word_range(&cs("\0\0"), 1), Some((0, 2)));
    }

    #[test]
    fn word_trailing_dot_with_continuation_cell() {
        assert_eq!(word_range(&cs("foo.\0 x"), 0), Some((0, 3)));
    }

    #[test]
    fn smart_url() {
        let s = "see https://a.b/c?x=1 now";
        assert_eq!(smart(s, 10).as_deref(), Some("https://a.b/c?x=1"));
        assert_eq!(smart_range(&cs(s), 4), Some((4, 21)));
        assert_eq!(smart(s, 0).as_deref(), Some("see"));
    }

    #[test]
    fn smart_path_with_location() {
        assert_eq!(
            smart("at src/main.rs:12:3 ok", 6).as_deref(),
            Some("src/main.rs:12:3")
        );
    }

    #[test]
    fn smart_falls_back_to_word_and_whitespace() {
        assert_eq!(smart("hello world", 7).as_deref(), Some("world"));
        assert_eq!(smart_range(&cs("a   b"), 2), Some((1, 4)));
        assert_eq!(smart("foo. bar", 1).as_deref(), Some("foo"));
    }

    #[test]
    fn smart_out_of_range() {
        assert_eq!(smart_range(&[], 0), None);
        assert_eq!(smart_range(&cs("abc"), 3), None);
    }

    #[test]
    fn smart_quoted_and_bracketed_content() {
        assert_eq!(smart("x=\"foo:bar\" y", 5).as_deref(), Some("foo:bar"));
        assert_eq!(smart("[1,2,3]", 3).as_deref(), Some("1,2,3"));
        assert_eq!(smart("f(a:b)", 3).as_deref(), Some("a:b"));
        assert_eq!(smart("`foo::bar`", 2).as_deref(), Some("foo::bar"));
        assert_eq!(smart("<a:b>", 1).as_deref(), Some("a:b"));
    }

    #[test]
    fn smart_delimiter_itself_is_not_content() {
        assert_eq!(smart_range(&cs("[1,2,3]"), 0), Some((0, 1)));
        assert_eq!(smart_range(&cs("[1,2,3]"), 6), Some((6, 7)));
    }

    #[test]
    fn smart_innermost_pair_wins() {
        assert_eq!(smart("((a:b))", 3).as_deref(), Some("a:b"));
        assert_eq!(smart("[(a:b)]", 3).as_deref(), Some("a:b"));
        // On the inner closer, only the outer pair has it as content.
        assert_eq!(smart("((a:b))", 5).as_deref(), Some("(a:b)"));
    }

    #[test]
    fn smart_spaces_disable_delimited_content() {
        assert_eq!(smart("\"foo bar\"", 2).as_deref(), Some("foo"));
    }

    #[test]
    fn smart_hint_beats_enclosing_quotes() {
        assert_eq!(smart_range(&cs("\"src/main.rs\""), 3), Some((1, 12)));
        assert_eq!(
            smart("(see https://a.b/c)", 8).as_deref(),
            Some("https://a.b/c")
        );
    }

    #[test]
    fn smart_wide_char_inside_hint() {
        let line = cs("/tmp/日\0 x");
        assert_eq!(smart_range(&line, 5), Some((0, 7)));
        assert_eq!(smart_range(&line, 6), Some((0, 7)));
    }

    #[test]
    fn smart_trailing_empty_cell_after_hint() {
        let line = cs("https://a.b/c\0\0");
        assert_eq!(smart_range(&line, 13), Some((0, 13)));
    }

    #[test]
    fn url_schemes() {
        for url in [
            "http://a.b",
            "https://a.b/c",
            "ftp://h/f",
            "file:///a/b",
            "ssh://u@h:22/p",
            "git://h/r.git",
            "ws://h:1/x",
            "wss://h/x",
        ] {
            assert_eq!(
                single(&format!("go {url} now")),
                Some((Url, url.into())),
                "{url}"
            );
        }
        assert_eq!(
            single("HTTPS://EXAMPLE.COM/X"),
            Some((Url, "HTTPS://EXAMPLE.COM/X".into()))
        );
    }

    #[test]
    fn url_mailto_is_email() {
        assert_eq!(
            hints("mailto:bob@example.com"),
            vec![(Email, "bob@example.com".to_string())]
        );
    }

    #[test]
    fn url_trailing_punctuation() {
        for (line, want) in [
            ("visit https://a.b/c.", "https://a.b/c"),
            ("https://a.b/c, and", "https://a.b/c"),
            ("https://a.b/c: x", "https://a.b/c"),
            ("https://a.b/c;", "https://a.b/c"),
            ("https://a.b/c!?", "https://a.b/c"),
            ("(https://a.b/c).", "https://a.b/c"),
            ("https://a.b/c?x=1&y=2.", "https://a.b/c?x=1&y=2"),
        ] {
            assert_eq!(single(line), Some((Url, want.into())), "{line}");
        }
    }

    #[test]
    fn url_balanced_brackets() {
        let wiki = "https://en.wikipedia.org/wiki/Rust_(programming_language)";
        assert_eq!(single(wiki), Some((Url, wiki.into())));
        assert_eq!(single(&format!("({wiki})")), Some((Url, wiki.into())));
        assert_eq!(single(&format!("({wiki}).")), Some((Url, wiki.into())));
        assert_eq!(
            single("(see https://a.b/c)"),
            Some((Url, "https://a.b/c".into()))
        );
        assert_eq!(
            single("[https://a.b/c]"),
            Some((Url, "https://a.b/c".into()))
        );
        assert_eq!(
            single("http://[::1]:80/x"),
            Some((Url, "http://[::1]:80/x".into()))
        );
    }

    #[test]
    fn url_in_quotes_and_angles() {
        for line in [
            "\"https://a.b/c\"",
            "'https://a.b/c'",
            "<https://a.b/c>",
            "`https://a.b/c`",
            "href=\"https://a.b/c\">x",
        ] {
            assert_eq!(single(line), Some((Url, "https://a.b/c".into())), "{line}");
        }
    }

    #[test]
    fn url_needs_a_body() {
        assert!(hints("http://").is_empty());
        assert!(hints("http://.").is_empty());
        assert!(hints("https:// x").is_empty());
        assert!(hints("see http://)").is_empty());
    }

    #[test]
    fn url_scheme_must_start_a_token() {
        assert!(hints("xhttp://a.b").is_empty());
        assert_eq!(
            single("git+ssh://host/x"),
            Some((Url, "ssh://host/x".into()))
        );
    }

    #[test]
    fn url_port_query_fragment() {
        let u = "http://localhost:3000/a/b?c=d&e=f#frag";
        assert_eq!(single(u), Some((Url, u.into())));
    }

    #[test]
    fn url_swallows_inner_hints() {
        let u = "https://github.com/a/b/commit/deadbeef1234567/src/main.rs";
        assert_eq!(hints(u), vec![(Url, u.to_string())]);
        let e = "ssh://git@github.com/x/y.git";
        assert_eq!(hints(e), vec![(Url, e.to_string())]);
        let ip = "http://10.0.0.1:8080/x";
        assert_eq!(hints(ip), vec![(Url, ip.to_string())]);
    }

    #[test]
    fn url_file_scheme_keeps_location() {
        assert_eq!(
            single("open file:///a/b.rs:3 now"),
            Some((Url, "file:///a/b.rs:3".into()))
        );
    }

    #[test]
    fn path_absolute() {
        assert_eq!(
            single("open /etc/hosts now"),
            Some((Path, "/etc/hosts".into()))
        );
        assert_eq!(
            single("/usr/local/bin"),
            Some((Path, "/usr/local/bin".into()))
        );
        assert_eq!(single("/tmp"), Some((Path, "/tmp".into())));
        assert_eq!(single("(/var/log/)"), Some((Path, "/var/log/".into())));
        assert_eq!(single("/.config/x"), Some((Path, "/.config/x".into())));
    }

    #[test]
    fn path_not_comments_or_lone_slash() {
        for line in [
            "// foo", "//foo", "///x", "/", "/ x", "a / b", "/* c */", "*/", "a:/b",
        ] {
            assert!(hints(line).is_empty(), "{line}: {:?}", hints(line));
        }
    }

    #[test]
    fn path_home_and_dot_prefixes() {
        assert_eq!(single("~/src/x"), Some((Path, "~/src/x".into())));
        assert_eq!(single("./run.sh"), Some((Path, "./run.sh".into())));
        assert_eq!(single("../up/file"), Some((Path, "../up/file".into())));
        assert_eq!(single("cd ../.."), Some((Path, "../..".into())));
        assert_eq!(
            single("~/.config/git/config"),
            Some((Path, "~/.config/git/config".into()))
        );
        assert!(hints("~/").is_empty());
    }

    #[test]
    fn path_relative() {
        assert_eq!(
            single("see src/main.rs now"),
            Some((Path, "src/main.rs".into()))
        );
        assert_eq!(single("dir/sub"), Some((Path, "dir/sub".into())));
        assert_eq!(single("use and/or here"), Some((Path, "and/or".into())));
        assert_eq!(single("a/b"), Some((Path, "a/b".into())));
        assert_eq!(single("@types/node"), Some((Path, "@types/node".into())));
        assert_eq!(single("$HOME/bin"), Some((Path, "$HOME/bin".into())));
    }

    #[test]
    fn path_bare_filenames() {
        for f in [
            "Cargo.toml",
            "main.rs",
            "README.md",
            "a.test.ts",
            ".eslintrc.json",
            "x.plist",
        ] {
            assert_eq!(
                single(&format!("edit {f} now")),
                Some((Path, f.into())),
                "{f}"
            );
        }
        assert_eq!(single("README.MD"), Some((Path, "README.MD".into())));
    }

    #[test]
    fn path_negatives() {
        for line in [
            "v1.2.3",
            "1.0",
            "e.g.",
            "i.e.",
            "etc.",
            "foo.bar",
            "hello",
            ".rs",
            "1/2",
            "12/25/2024",
            "50/50",
            "3.5/4",
            "a.tar.gz",
            "foo.rs.bak",
        ] {
            assert!(hints(line).is_empty(), "{line}: {:?}", hints(line));
        }
    }

    #[test]
    fn path_location_colon() {
        for (line, want) in [
            ("src/main.rs:12:3", "src/main.rs:12:3"),
            ("main.rs:42", "main.rs:42"),
            ("at src/main.rs:12.", "src/main.rs:12"),
            ("src/main.rs:12:3: error", "src/main.rs:12:3"),
            ("src/main.rs:12:3:", "src/main.rs:12:3"),
            ("src/main.rs: error", "src/main.rs"),
            ("a.rs:12abc", "a.rs"),
            ("/abs/a.rs:7", "/abs/a.rs:7"),
            ("src/lib.rs:1:2:3", "src/lib.rs:1:2"),
        ] {
            assert_eq!(single(line), Some((Path, want.into())), "{line}");
        }
    }

    #[test]
    fn path_location_parens() {
        for (line, want) in [
            ("src/main.rs(42,7): error", "src/main.rs(42,7)"),
            ("a.rs(12)", "a.rs(12)"),
            ("see a.rs(12).", "a.rs(12)"),
            ("file(1).txt", "file(1).txt"),
        ] {
            assert_eq!(single(line), Some((Path, want.into())), "{line}");
        }
    }

    #[test]
    fn path_hash_line_is_part_of_the_token() {
        assert_eq!(
            single("src/main.rs#L12"),
            Some((Path, "src/main.rs#L12".into()))
        );
        assert_eq!(single("main.rs#L12"), Some((Path, "main.rs#L12".into())));
    }

    #[test]
    fn path_trailing_punctuation_and_wrappers() {
        for (line, want) in [
            ("see src/main.rs, then", "src/main.rs"),
            ("(src/main.rs)", "src/main.rs"),
            ("[src/a.rs]", "src/a.rs"),
            ("{src/a.rs}", "src/a.rs"),
            ("src/main.rs.", "src/main.rs"),
            ("foo.rs!", "foo.rs"),
            ("\"src/main.rs\"", "src/main.rs"),
            ("'src/a.rs'", "src/a.rs"),
            ("`src/a.rs`", "src/a.rs"),
            ("**src/a.rs**", "src/a.rs"),
        ] {
            assert_eq!(single(line), Some((Path, want.into())), "{line}");
        }
    }

    #[test]
    fn path_terminators_split_tokens() {
        assert_eq!(
            texts("a/b|c/d", Path),
            vec!["a/b".to_string(), "c/d".to_string()]
        );
        assert_eq!(
            texts("a/b;c/d", Path),
            vec!["a/b".to_string(), "c/d".to_string()]
        );
        assert_eq!(texts("<x/y>", Path), vec!["x/y".to_string()]);
    }

    #[test]
    fn path_after_assignment() {
        assert_eq!(
            single("--file=src/main.rs"),
            Some((Path, "src/main.rs".into()))
        );
        assert_eq!(single("PATH=/usr/bin"), Some((Path, "/usr/bin".into())));
    }

    #[test]
    fn path_markdown_link_and_brackets() {
        assert_eq!(single("[docs](src/a.rs)"), Some((Path, "src/a.rs".into())));
        assert_eq!(
            single("app/[id]/page.tsx"),
            Some((Path, "app/[id]/page.tsx".into()))
        );
        assert_eq!(single("foo(bar"), None);
        assert_eq!(single("src/a(b"), Some((Path, "src/a".into())));
    }

    #[test]
    fn path_unicode_segments() {
        assert_eq!(
            single("src/日本/файл.rs x"),
            Some((Path, "src/日本/файл.rs".into()))
        );
    }

    #[test]
    fn path_beats_email_for_files_but_not_addresses() {
        assert_eq!(single("me@host.io"), Some((Email, "me@host.io".into())));
        assert_eq!(single("me@host.sh"), Some((Email, "me@host.sh".into())));
        assert_eq!(
            single("x/me@host.com"),
            Some((Path, "x/me@host.com".into()))
        );
    }

    #[test]
    fn scp_style_splits_email_and_path() {
        assert_eq!(
            hints("git@github.com:cartermp/term.git"),
            vec![
                (Email, "git@github.com".to_string()),
                (Path, "cartermp/term.git".to_string())
            ]
        );
    }

    #[test]
    fn email_valid() {
        assert_eq!(
            single("mail bob@example.com now"),
            Some((Email, "bob@example.com".into()))
        );
        assert_eq!(
            single("a.b+tag_x%y@sub.example.co.uk."),
            Some((Email, "a.b+tag_x%y@sub.example.co.uk".into()))
        );
        assert_eq!(
            single("(bob@example.com),"),
            Some((Email, "bob@example.com".into()))
        );
        assert_eq!(
            single("<bob@example.com>"),
            Some((Email, "bob@example.com".into()))
        );
    }

    #[test]
    fn email_invalid() {
        for line in [
            "foo@bar",
            "foo@bar.c",
            "@example.com",
            "foo@.com",
            "foo@bar..com",
            "a@b.c1",
            "foo@-bar.com",
            "a@@b.com",
            "@",
            "x@",
        ] {
            assert!(texts(line, Email).is_empty(), "{line}: {:?}", hints(line));
        }
    }

    #[test]
    fn uuid_valid() {
        let u = "123e4567-e89b-12d3-a456-426614174000";
        assert_eq!(single(&format!("id={u},")), Some((Uuid, u.into())));
        let upper = u.to_uppercase();
        assert_eq!(single(&format!("({upper})")), Some((Uuid, upper.clone())));
        assert_eq!(single(u), Some((Uuid, u.into())));
    }

    #[test]
    fn uuid_must_be_bounded() {
        for line in [
            "x123e4567-e89b-12d3-a456-426614174000",
            "123e4567-e89b-12d3-a456-4266141740001",
            "-123e4567-e89b-12d3-a456-426614174000",
            "123e4567-e89b-12d3-a456-426614174000-1",
            "123e4567e89b-12d3-a456-426614174000",
            "123e4567-e89b-12d3-a456-42661417400g",
        ] {
            assert!(texts(line, Uuid).is_empty(), "{line}");
        }
    }

    #[test]
    fn uuid_inside_path_belongs_to_path() {
        let p = "/var/db/123e4567-e89b-12d3-a456-426614174000/x";
        assert_eq!(hints(p), vec![(Path, p.to_string())]);
    }

    #[test]
    fn git_hash_valid() {
        assert_eq!(single("a1b2c3d"), Some((GitHash, "a1b2c3d".into())));
        assert_eq!(
            single("commit deadbeef"),
            Some((GitHash, "deadbeef".into()))
        );
        let full = "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0";
        assert_eq!(
            single(&format!("commit {full}")),
            Some((GitHash, full.into()))
        );
        assert_eq!(
            single("fixed in a1b2c3d."),
            Some((GitHash, "a1b2c3d".into()))
        );
        assert_eq!(single("(a1b2c3d)"), Some((GitHash, "a1b2c3d".into())));
        assert_eq!(
            single("* a1b2c3d Fix bug"),
            Some((GitHash, "a1b2c3d".into()))
        );
    }

    #[test]
    fn git_hash_invalid() {
        let long = format!("a1{}", "b".repeat(39));
        for line in [
            "1234567",
            "12345678",
            "abcdefa",
            "facade",
            "a1b2c3",
            "A1B2C3D",
            "x1a2b3c4d",
            "a1b2c3dz",
            "a1b2c3d-foo",
            "foo-a1b2c3d",
            "a1b2c3d_x",
            "0xa1b2c3d4",
            "a1b2c3d.5",
            &long,
        ] {
            assert!(texts(line, GitHash).is_empty(), "{line}: {:?}", hints(line));
        }
    }

    #[test]
    fn git_hash_dotted_filename_is_a_path() {
        assert_eq!(single("a1b2c3d.txt"), Some((Path, "a1b2c3d.txt".into())));
    }

    #[test]
    fn ipv4_valid() {
        assert_eq!(single("10.0.0.1"), Some((Ipv4, "10.0.0.1".into())));
        assert_eq!(
            single("ip 192.168.1.1:8080 up"),
            Some((Ipv4, "192.168.1.1:8080".into()))
        );
        assert_eq!(single("ip=127.0.0.1,"), Some((Ipv4, "127.0.0.1".into())));
        assert_eq!(
            single("255.255.255.255."),
            Some((Ipv4, "255.255.255.255".into()))
        );
        assert_eq!(single("1.2.3.4:"), Some((Ipv4, "1.2.3.4".into())));
        assert_eq!(single("user@10.0.0.1"), Some((Ipv4, "10.0.0.1".into())));
    }

    #[test]
    fn ipv4_invalid() {
        for line in [
            "1.2.3.4.5",
            "v1.2.3.4",
            "256.1.1.1",
            "1.2.3",
            "1.2.3.4567",
            "a1.2.3.4",
            "1234.2.3.4",
            "1.2.3.4a",
            "foo.1.2.3.4",
        ] {
            assert!(texts(line, Ipv4).is_empty(), "{line}: {:?}", hints(line));
        }
    }

    #[test]
    fn ipv4_bad_port_is_dropped_not_the_address() {
        assert_eq!(single("1.2.3.4:0"), Some((Ipv4, "1.2.3.4".into())));
        assert_eq!(single("1.2.3.4:99999"), Some((Ipv4, "1.2.3.4".into())));
        assert_eq!(
            single("1.2.3.4:65535"),
            Some((Ipv4, "1.2.3.4:65535".into()))
        );
    }

    #[test]
    fn adjacent_hints_in_order() {
        assert_eq!(
            hints("https://a.b src/main.rs bob@x.io a1b2c3d 10.0.0.1"),
            vec![
                (Url, "https://a.b".to_string()),
                (Path, "src/main.rs".to_string()),
                (Email, "bob@x.io".to_string()),
                (GitHash, "a1b2c3d".to_string()),
                (Ipv4, "10.0.0.1".to_string()),
            ]
        );
    }

    #[test]
    fn hints_are_ordered_and_disjoint_with_cell_ranges() {
        let line = cs("  /tmp/a.rs:3  https://x.y/z");
        let found = scan_hints(&line);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].start, found[0].end), (2, 13));
        assert_eq!((found[1].start, found[1].end), (15, 28));
        assert!(!hints_overlap(&found[0], &found[1]));
        assert!(hints_overlap(&found[0], &found[0]));
    }

    #[test]
    fn hints_keep_cell_alignment_with_nul_cells() {
        let line = cs("ab\0/tmp/foo\0\0cd");
        let found = scan_hints(&line);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].start, found[0].end), (3, 11));
        assert_eq!(found[0].text, "/tmp/foo");
    }

    #[test]
    fn nul_separates_tokens() {
        assert_eq!(
            texts("src/a.rs\0src/b.rs", Path),
            vec!["src/a.rs".to_string(), "src/b.rs".to_string()]
        );
        assert!(hints("htt\0ps://a.b").is_empty());
    }

    #[test]
    fn wide_char_continuation_stays_inside_hints() {
        let line = cs("/tmp/日\0本\0/x y");
        let found = scan_hints(&line);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].start, found[0].end), (0, 11));
        assert_eq!(found[0].text, "/tmp/日本/x");
        assert!(!found[0].text.contains('\0'));
    }

    #[test]
    fn unicode_text_mixed_with_hints() {
        assert_eq!(
            hints("héllo wörld https://a.b/é ✓ ~/日本.txt"),
            vec![
                (Url, "https://a.b/é".to_string()),
                (Path, "~/日本.txt".to_string())
            ]
        );
    }

    #[test]
    fn degenerate_inputs_do_not_panic() {
        assert!(scan_hints(&[]).is_empty());
        assert!(scan_hints(&['\0'; 8]).is_empty());
        assert!(scan_hints(&cs("   ")).is_empty());
        for s in [
            "@", "/", ":", "(", ")", "#", ".", "http://", "1.", "::", "\0/\0", "a@",
        ] {
            let _ = scan_hints(&cs(s));
        }
    }

    #[test]
    fn fuzz_invariants() {
        let alphabet: Vec<char> = "a1/.:()[]@-_ \0日h t p s#\"'xef0,<>$~=\\%9+*?!|&\t"
            .chars()
            .collect();
        let pieces = [
            "http://", "https://", "/", "..", "@x.io", "a1b2c3d", "1.2.3.4", ":12",
        ];
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for _ in 0..3000 {
            let len = next() % 60;
            let mut line = Vec::new();
            while line.len() < len {
                if next() % 6 == 0 {
                    line.extend(pieces[next() % pieces.len()].chars());
                } else {
                    line.push(alphabet[next() % alphabet.len()]);
                }
            }
            let mut prev_end = 0;
            for h in scan_hints(&line) {
                assert!(h.start < h.end && h.end <= line.len(), "{line:?} {h:?}");
                assert!(h.start >= prev_end, "{line:?}");
                prev_end = h.end;
                let want: String = line[h.start..h.end]
                    .iter()
                    .filter(|c| **c != '\0')
                    .collect();
                assert_eq!(h.text, want, "{line:?}");
            }
            for idx in 0..=line.len() {
                let w = word_range(&line, idx);
                let s = smart_range(&line, idx);
                if idx < line.len() {
                    let (a, b) = w.expect("word");
                    assert!(a <= idx && idx < b && b <= line.len(), "{line:?} {idx}");
                    let (a, b) = s.expect("smart");
                    assert!(a < b && b <= line.len(), "{line:?} {idx}");
                } else {
                    assert!(w.is_none() && s.is_none());
                }
            }
        }
    }

    #[test]
    fn long_lines_stay_fast() {
        let n = 50_000;
        let inputs: Vec<(&str, Vec<char>)> = vec![
            (
                "prose",
                "see src/main.rs:1 and https://a.b/c x a1b2c3d 10.0.0.1 "
                    .repeat(n / 50)
                    .chars()
                    .collect(),
            ),
            ("one token", vec!['a'; n]),
            ("slashes", vec!['/'; n]),
            ("dots", vec!['.'; n]),
            ("opens", "a(".repeat(n / 2).chars().collect()),
            ("closes", "a)".repeat(n / 2).chars().collect()),
            ("brackets", "[a](b/c)".repeat(n / 8).chars().collect()),
            (
                "url closers",
                format!("http://{}", ")".repeat(n)).chars().collect(),
            ),
            ("urls", "http://".repeat(n / 7).chars().collect()),
            ("urls dot", "http://.".repeat(n / 8).chars().collect()),
            ("ats", vec!['@'; n]),
            ("local ats", "a.a@".repeat(n / 4).chars().collect()),
            ("hex", vec!['a'; n]),
            ("digits", "1.".repeat(n / 2).chars().collect()),
            ("ip dots", "1.2.3.".repeat(n / 6).chars().collect()),
            ("uuid dashes", "-1234567".repeat(n / 8).chars().collect()),
            ("nuls", vec!['\0'; n]),
            ("wide", "日\0".repeat(n / 2).chars().collect()),
            ("colons", ":1".repeat(n / 2).chars().collect()),
        ];
        let start = Instant::now();
        for (name, line) in &inputs {
            let t = Instant::now();
            let _ = scan_hints(line);
            let _ = smart_range(line, line.len() / 2);
            let _ = word_range(line, line.len() / 2);
            assert!(
                t.elapsed().as_millis() < 1000,
                "{name} took {:?}",
                t.elapsed()
            );
        }
        assert!(start.elapsed().as_secs() < 10);
    }

    #[test]
    fn parse_path_ref_locations() {
        let r = |p: &str, l: Option<u32>, c: Option<u32>| PathRef {
            path: p.to_string(),
            line: l,
            col: c,
        };
        assert_eq!(parse_path_ref("a.rs"), r("a.rs", None, None));
        assert_eq!(parse_path_ref("a.rs:12"), r("a.rs", Some(12), None));
        assert_eq!(parse_path_ref("a.rs:12:3"), r("a.rs", Some(12), Some(3)));
        assert_eq!(parse_path_ref("a.rs:12:3:"), r("a.rs", Some(12), Some(3)));
        assert_eq!(parse_path_ref("a.rs(12)"), r("a.rs", Some(12), None));
        assert_eq!(parse_path_ref("a.rs(12,3)"), r("a.rs", Some(12), Some(3)));
        assert_eq!(parse_path_ref("a.rs(12, 3):"), r("a.rs", Some(12), Some(3)));
        assert_eq!(
            parse_path_ref("src/a.rs#L12"),
            r("src/a.rs", Some(12), None)
        );
        assert_eq!(parse_path_ref("/abs/a.rs:7"), r("/abs/a.rs", Some(7), None));
    }

    #[test]
    fn parse_path_ref_quotes_and_plain_paths() {
        assert_eq!(parse_path_ref("\"a b.rs:3\"").path, "a b.rs");
        assert_eq!(parse_path_ref("'a.rs'").path, "a.rs");
        assert_eq!(parse_path_ref("  a.rs  ").path, "a.rs");
        assert_eq!(parse_path_ref("my(1).png").path, "my(1).png");
        assert_eq!(parse_path_ref("a.rs#Lx").path, "a.rs#Lx");
        assert_eq!(parse_path_ref("a.rs:note").path, "a.rs:note");
    }

    #[test]
    fn parse_path_ref_windows_is_not_special() {
        assert_eq!(parse_path_ref("C:\\x\\y.rs").path, "C:\\x\\y.rs");
        assert_eq!(parse_path_ref("C:\\x\\y.rs:4").line, Some(4));
    }

    #[test]
    fn parse_path_ref_invalid_numbers_stay_in_path() {
        let r = parse_path_ref("a.rs:99999999999");
        assert_eq!(
            (r.path.as_str(), r.line, r.col),
            ("a.rs:99999999999", None, None)
        );
        let r = parse_path_ref("a.rs:99999999999:3");
        assert_eq!(
            (r.path.as_str(), r.line, r.col),
            ("a.rs:99999999999", Some(3), None)
        );
        let r = parse_path_ref("a.rs:+5");
        assert_eq!((r.path.as_str(), r.line), ("a.rs:+5", None));
        let r = parse_path_ref("a.rs:4294967295");
        assert_eq!(r.line, Some(u32::MAX));
    }

    #[test]
    fn parse_path_ref_never_empties_the_path() {
        assert_eq!(parse_path_ref(":12").path, ":12");
        assert_eq!(parse_path_ref("12").path, "12");
        assert_eq!(parse_path_ref("").path, "");
        assert_eq!(parse_path_ref("(3)").path, "(3)");
        assert_eq!(parse_path_ref("#L3").path, "#L3");
        assert_eq!(parse_path_ref("a:").path, "a:");
    }

    #[test]
    fn parse_path_ref_file_urls() {
        let r = parse_path_ref("file:///a/b.rs:3");
        assert_eq!((r.path.as_str(), r.line), ("/a/b.rs", Some(3)));
        assert_eq!(parse_path_ref("file://localhost/a/b").path, "/a/b");
        assert_eq!(parse_path_ref("FILE:///a/b").path, "/a/b");
        assert_eq!(
            parse_path_ref("file:///My%20Dir/%E6%97%A5.txt").path,
            "/My Dir/日.txt"
        );
        assert_eq!(parse_path_ref("file:///a%zz%4").path, "/a%zz%4");
        assert_eq!(parse_path_ref("file:///a%FF").path, "/a%FF");
        assert_eq!(parse_path_ref("/plain%20name").path, "/plain%20name");
    }

    #[test]
    fn labels_single_and_multi_char() {
        assert_eq!(assign_labels(3, "abc"), ["a", "b", "c"]);
        assert_eq!(assign_labels(4, "abc"), ["aa", "ab", "ac", "ba"]);
        assert_eq!(assign_labels(1, "xyz"), ["x"]);
        assert_eq!(
            assign_labels(9, "abc").last().map(String::as_str),
            Some("cc")
        );
        assert_eq!(
            assign_labels(10, "abc").last().map(String::as_str),
            Some("baa")
        );
    }

    #[test]
    fn labels_default_alphabet_sizes() {
        let alphabet = "asdfghjklqwertyuiopzxcvbnm";
        let one = assign_labels(26, alphabet);
        assert!(one.iter().all(|l| l.len() == 1));
        assert_eq!(one[0], "a");
        let two = assign_labels(27, alphabet);
        assert_eq!(two.len(), 27);
        assert!(two.iter().all(|l| l.len() == 2));
        assert_eq!(&two[..2], ["aa", "as"]);
    }

    #[test]
    fn labels_are_unique_and_prefix_free() {
        for (count, alphabet) in [
            (100, "abc"),
            (500, "asdf"),
            (26, "asdfghjklqwertyuiopzxcvbnm"),
        ] {
            let labels = assign_labels(count, alphabet);
            assert_eq!(labels.len(), count);
            for (i, a) in labels.iter().enumerate() {
                for b in &labels[i + 1..] {
                    assert!(
                        !b.starts_with(a.as_str()) && !a.starts_with(b.as_str()),
                        "{a} {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn labels_edge_cases() {
        assert!(assign_labels(0, "abc").is_empty());
        assert!(assign_labels(5, "").is_empty());
        assert_eq!(assign_labels(1, "a"), ["a"]);
        assert!(assign_labels(2, "a").is_empty());
        assert_eq!(assign_labels(4, "abab"), ["aa", "ab", "ba", "bb"]);
        assert_eq!(
            assign_labels(usize::MAX, "asdfghjklqwertyuiopzxcvbnm").len(),
            100_000
        );
    }

    #[test]
    fn logical_line_bounds_cases() {
        assert_eq!(logical_line_bounds(&[], 5), (0, 0));
        assert_eq!(logical_line_bounds(&[false], 0), (0, 0));
        let flags = [false, true, true, false, true, false];
        assert_eq!(logical_line_bounds(&flags, 0), (0, 0));
        assert_eq!(logical_line_bounds(&flags, 1), (1, 3));
        assert_eq!(logical_line_bounds(&flags, 2), (1, 3));
        assert_eq!(logical_line_bounds(&flags, 3), (1, 3));
        assert_eq!(logical_line_bounds(&flags, 4), (4, 5));
        assert_eq!(logical_line_bounds(&flags, 5), (4, 5));
        assert_eq!(logical_line_bounds(&flags, 99), (4, 5));
        assert_eq!(logical_line_bounds(&[true, true], 1), (0, 1));
    }

    #[test]
    fn shell_quote_safe_paths_are_unchanged() {
        for p in [
            "a",
            "/usr/local/bin",
            "a_b-c.d",
            "x@y%z+w=v:u,t",
            "é/日本/x.txt",
        ] {
            assert_eq!(shell_quote(p), p);
        }
    }

    #[test]
    fn shell_quote_escapes_unsafe_characters() {
        assert_eq!(shell_quote("my file (1).png"), "my\\ file\\ \\(1\\).png");
        assert_eq!(shell_quote("a$b&c;d*e?f"), "a\\$b\\&c\\;d\\*e\\?f");
        assert_eq!(shell_quote("it's"), "it\\'s");
        assert_eq!(shell_quote("a\"b`c\\d"), "a\\\"b\\`c\\\\d");
        assert_eq!(shell_quote("~/x"), "\\~/x");
        assert_eq!(shell_quote("a#b!c"), "a\\#b\\!c");
    }

    #[test]
    fn shell_quote_uses_single_quotes_for_control_characters() {
        assert_eq!(shell_quote("a\nb"), "'a\nb'");
        assert_eq!(shell_quote("a\tb"), "'a\tb'");
        assert_eq!(shell_quote("it's\nx"), "'it'\\''s\nx'");
        assert_eq!(shell_quote("a\u{7f}b"), "'a\u{7f}b'");
    }

    #[test]
    fn shell_quote_empty_and_special_cases() {
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("=ls"), "\\=ls");
        assert_eq!(shell_quote("a=b"), "a=b");
        assert_eq!(shell_quote("e\u{301}.txt"), "e\u{301}.txt");
        assert_eq!(shell_quote("📁"), "\\📁");
    }
}
