//! Pure helpers for pasting text and dropped files into a PTY.

/// How much of a paste we show before asking for confirmation, in lines.
pub const CONFIRM_LINES: usize = 2;
/// Pastes larger than this are always confirmed, even when bracketed.
pub const CONFIRM_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paste {
    pub text: String,
    pub lines: usize,
    pub removed_controls: usize,
}

/// Remove everything that could escape the paste or run commands behind the
/// user's back: ESC (which can end a bracketed paste early with `ESC[201~`),
/// other C0/C1 controls and DEL. Tabs and line breaks are kept; line breaks
/// are normalised to `\n`.
pub fn sanitize(input: &str) -> Paste {
    let mut text = String::with_capacity(input.len());
    let mut removed = 0;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                text.push('\n');
            }
            '\n' | '\t' => text.push(c),
            c if c.is_control() => removed += 1,
            c => text.push(c),
        }
    }
    let lines = text.matches('\n').count() + usize::from(!text.is_empty() && !text.ends_with('\n'));
    Paste {
        text,
        lines,
        removed_controls: removed,
    }
}

impl Paste {
    /// A paste that would run commands: several lines going to a program that
    /// did not ask for bracketed paste (the shell executes each line as typed).
    pub fn needs_confirmation(&self, bracketed: bool) -> bool {
        if self.text.len() > CONFIRM_BYTES {
            return true;
        }
        !bracketed && self.text.trim_end_matches('\n').contains('\n')
    }

    pub fn summary(&self) -> String {
        let lines = self.lines;
        let mut summary = format!(
            "Paste {lines} line{} ({} B)?",
            if lines == 1 { "" } else { "s" },
            self.text.len()
        );
        if self.removed_controls > 0 {
            summary += &format!(" Control characters removed: {}.", self.removed_controls);
        }
        summary
    }

    /// Bytes that insert the text without ever running it: newlines are
    /// quoted (Ctrl-V Ctrl-J) when the program did not ask for bracketed paste.
    pub fn encode_inserted(&self, bracketed: bool) -> Vec<u8> {
        if bracketed {
            return self.encode(true);
        }
        self.text.replace('\n', "\x16\n").into_bytes()
    }

    /// Bytes to write: bracketed when negotiated, otherwise newlines become
    /// carriage returns like a typed Enter.
    pub fn encode(&self, bracketed: bool) -> Vec<u8> {
        if bracketed {
            let mut out = Vec::with_capacity(self.text.len() + 12);
            out.extend_from_slice(b"\x1b[200~");
            out.extend_from_slice(self.text.as_bytes());
            out.extend_from_slice(b"\x1b[201~");
            out
        } else {
            self.text.replace('\n', "\r").into_bytes()
        }
    }
}

/// Space-separated quoted paths for a drag-and-drop, with a trailing space so
/// the user can keep typing.
pub fn dropped_paths(paths: &[String], quote: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    for path in paths {
        out.push_str(&quote(path));
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserted_text_never_contains_a_bare_newline() {
        let pasted = sanitize("for i in 1\ndo echo\ndone");
        assert_eq!(
            pasted.encode_inserted(false),
            b"for i in 1\x16\ndo echo\x16\ndone"
        );
        assert_eq!(pasted.encode_inserted(true), pasted.encode(true));
    }

    #[test]
    fn escape_sequences_cannot_end_a_bracketed_paste() {
        let paste = sanitize("ls\x1b[201~; rm -rf ~\n");
        assert!(!paste.text.contains('\x1b'));
        assert_eq!(paste.removed_controls, 1);
        let bytes = paste.encode(true);
        assert_eq!(bytes.iter().filter(|b| **b == 0x1b).count(), 2);
    }

    #[test]
    fn controls_are_removed_but_whitespace_survives() {
        let paste = sanitize("a\tb\x07c\x7fd\u{9b}e\r\nf\rg");
        assert_eq!(paste.text, "a\tbcde\nf\ng");
        assert_eq!(paste.removed_controls, 3);
        assert_eq!(paste.lines, 3);
    }

    #[test]
    fn multi_line_plain_pastes_need_confirmation() {
        let multi = sanitize("one\ntwo");
        assert!(multi.needs_confirmation(false));
        assert!(!multi.needs_confirmation(true));
        assert!(!sanitize("single line\n").needs_confirmation(false));
        assert!(!sanitize("").needs_confirmation(false));
    }

    #[test]
    fn huge_pastes_are_always_confirmed() {
        let huge = sanitize(&"x".repeat(CONFIRM_BYTES + 1));
        assert!(huge.needs_confirmation(true));
    }

    #[test]
    fn plain_encoding_turns_newlines_into_enter() {
        assert_eq!(sanitize("a\nb\n").encode(false), b"a\rb\r");
    }

    #[test]
    fn summary_pluralises() {
        assert_eq!(sanitize("a\nb").summary(), "Paste 2 lines (3 B)?");
        assert_eq!(sanitize("a").summary(), "Paste 1 line (1 B)?");
        assert!(
            sanitize("a\u{1b}b")
                .summary()
                .ends_with("Control characters removed: 1.")
        );
    }

    #[test]
    fn dropped_paths_are_quoted_and_separated() {
        let quoted = dropped_paths(&["a b".to_string(), "c".to_string()], |p| format!("'{p}'"));
        assert_eq!(quoted, "'a b' 'c' ");
    }
}
