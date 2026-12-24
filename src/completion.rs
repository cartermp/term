// Ghost-text engine: suggests completions from shell history inline.
// Tab completion is handled natively by zsh — we just pass \t through.

use std::sync::OnceLock;

pub struct Engine {
    /// `~/.zsh_history` parsed on first `.ghost()` call rather than at app
    /// startup — keeps the read+dedupe cost (and however many KB / MB of
    /// strings the user has accumulated) out of the base process footprint
    /// until ghost text is actually needed.
    history: OnceLock<Vec<String>>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            history: OnceLock::new(),
        }
    }

    /// Commands from `~/.zsh_history`, newest first and de-duplicated.
    pub fn history(&self) -> &[String] {
        self.history.get_or_init(load_history)
    }

    /// Returns the suffix to append as ghost text, or None. `recent` holds this
    /// session's commands, newest first; they win over the history file.
    pub fn ghost<'a>(
        &'a self,
        recent: impl Iterator<Item = &'a String>,
        prefix: &str,
        cursor_at_end: bool,
    ) -> Option<&'a str> {
        if !cursor_at_end || prefix.trim().is_empty() {
            return None;
        }
        let history = self.history.get_or_init(load_history);
        recent
            .chain(history)
            .find(|h| h.starts_with(prefix) && h.as_str() != prefix && !h.contains('\n'))
            .map(|h| &h[prefix.len()..])
    }
}

#[cfg(test)]
impl Engine {
    fn with_history(items: &[&str]) -> Self {
        let history = OnceLock::new();
        let _ = history.set(items.iter().map(|s| s.to_string()).collect());
        Self { history }
    }
}

fn load_history() -> Vec<String> {
    let path = match std::env::var("HOME") {
        Ok(h) => std::path::PathBuf::from(h).join(".zsh_history"),
        Err(_) => return vec![],
    };
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(_) => return vec![],
    };
    parse_history(&data)
}

/// Decode a zsh history file into unique commands, newest first.
fn parse_history(data: &[u8]) -> Vec<String> {
    // zsh stores some bytes as 0x83 followed by the byte XOR 0x20.
    let mut plain = Vec::with_capacity(data.len());
    let mut bytes = data.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte == 0x83 {
            plain.extend(bytes.next().map(|next| next ^ 0x20));
        } else {
            plain.push(byte);
        }
    }
    let text = String::from_utf8_lossy(&plain);

    // A trailing backslash marks a newline inside a multi-line command.
    let mut entries: Vec<String> = Vec::new();
    let mut continuing = false;
    for line in text.lines() {
        let (body, continues) = match line.strip_suffix('\\') {
            Some(body) => (body, true),
            None => (line, false),
        };
        match entries.last_mut() {
            Some(entry) if continuing => {
                entry.push('\n');
                entry.push_str(body);
            }
            _ => entries.push(strip_timestamp(body).to_string()),
        }
        continuing = continues;
    }

    let mut seen = std::collections::HashSet::new();
    entries
        .iter()
        .rev()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty() && seen.insert(*entry))
        .map(str::to_string)
        .collect()
}

/// Drop the extended-history prefix `: 1234567890:0;`.
fn strip_timestamp(line: &str) -> &str {
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    line.strip_prefix(':')
        .and_then(|rest| rest.split_once(';'))
        .filter(|(stamp, _)| {
            stamp
                .trim_start()
                .split_once(':')
                .is_some_and(|(start, elapsed)| numeric(start) && numeric(elapsed))
        })
        .map_or(line, |(_, command)| command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghost_returns_suffix_for_matching_prefix() {
        let e = Engine::with_history(&["cargo build --release"]);
        assert_eq!(
            e.ghost(std::iter::empty(), "cargo", true),
            Some(" build --release")
        );
    }

    #[test]
    fn history_exposes_loaded_commands_in_order() {
        let e = Engine::with_history(&["b", "a"]);
        assert_eq!(e.history(), ["b", "a"]);
    }

    #[test]
    fn ghost_no_match_returns_none() {
        let e = Engine::with_history(&["cargo build"]);
        assert_eq!(e.ghost(std::iter::empty(), "git", true), None);
    }

    #[test]
    fn ghost_empty_prefix_returns_none() {
        let e = Engine::with_history(&["cargo build"]);
        assert_eq!(e.ghost(std::iter::empty(), "", true), None);
    }

    #[test]
    fn ghost_whitespace_only_prefix_returns_none() {
        let e = Engine::with_history(&["cargo build"]);
        assert_eq!(e.ghost(std::iter::empty(), "   ", true), None);
    }

    #[test]
    fn ghost_exact_match_returns_none() {
        let e = Engine::with_history(&["cargo build"]);
        assert_eq!(e.ghost(std::iter::empty(), "cargo build", true), None);
    }

    #[test]
    fn ghost_cursor_not_at_end_returns_none() {
        let e = Engine::with_history(&["cargo build"]);
        assert_eq!(e.ghost(std::iter::empty(), "cargo", false), None);
    }

    #[test]
    fn ghost_returns_first_history_entry_match() {
        // history is stored most-recent-first; first match wins
        let e = Engine::with_history(&["cargo test", "cargo build"]);
        assert_eq!(e.ghost(std::iter::empty(), "cargo", true), Some(" test"));
    }

    #[test]
    fn ghost_full_prefix_match_with_trailing_space() {
        let e = Engine::with_history(&["git commit -m 'fix'"]);
        assert_eq!(
            e.ghost(std::iter::empty(), "git ", true),
            Some("commit -m 'fix'")
        );
    }

    #[test]
    fn history_keeps_multi_line_and_semicolon_commands_whole() {
        let file =
            ": 1:0;for i in 1 2\\\ndo echo $i\\\ndone\n: 2:0;cd a; ls; pwd\n: not; stamped\n";
        assert_eq!(
            parse_history(file.as_bytes()),
            [
                ": not; stamped",
                "cd a; ls; pwd",
                "for i in 1 2\ndo echo $i\ndone"
            ]
        );
    }

    #[test]
    fn history_decodes_zsh_escaped_bytes() {
        // U+00C3 is C3 83 in UTF-8; zsh writes the 83 as 83 A3.
        assert_eq!(parse_history(b"echo \xc3\x83\xa3\n"), ["echo \u{c3}"]);
    }

    #[test]
    fn ghost_never_offers_a_multi_line_command() {
        let e = Engine::with_history(&["for i in 1\ndo x\ndone", "for x in 2"]);
        assert_eq!(e.ghost(std::iter::empty(), "for", true), Some(" x in 2"));
    }

    #[test]
    fn ghost_prefers_commands_from_this_session() {
        let e = Engine::with_history(&["cargo test"]);
        let recent = ["cargo run".to_string()];
        assert_eq!(e.ghost(recent.iter(), "cargo ", true), Some("run"));
        assert_eq!(e.ghost(recent.iter(), "cargo t", true), Some("est"));
    }
}
