//! Shell-integration vocabulary: prompt marks (OSC 133), terminal-originated
//! events (bell, notifications, clipboard writes) and progress reports.
use std::time::Duration;

/// Where a command is in its prompt → run → finished life cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkState {
    /// The prompt is displayed and the user is typing.
    Prompt,
    Running,
    /// Finished with the shell-reported exit status, when known.
    Finished(Option<i32>),
}

/// One prompt and the command that was typed at it. Rows are *absolute*: they
/// are stable while the screen scrolls (see `TerminalState::grid_row_of`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptMark {
    pub row: i64,
    pub output_start: Option<i64>,
    /// Last row of output, inclusive. `None` when the command printed nothing.
    pub output_end: Option<i64>,
    pub state: MarkState,
    pub command: String,
    pub duration: Option<Duration>,
}

impl PromptMark {
    pub fn new(row: i64) -> Self {
        Self {
            row,
            output_start: None,
            output_end: None,
            state: MarkState::Prompt,
            command: String::new(),
            duration: None,
        }
    }

    pub fn failed(&self) -> bool {
        matches!(self.state, MarkState::Finished(Some(code)) if code != 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressKind {
    Normal,
    Error,
    Indeterminate,
    Warning,
}

/// ConEmu/Windows Terminal style `OSC 9 ; 4 ; state ; percent` progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub kind: ProgressKind,
    pub percent: u8,
}

/// Things a program asked the host to do. They are queued by the parser and
/// drained by the event loop so the parser itself never performs I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    Bell,
    Notify {
        title: String,
        body: String,
    },
    /// Decoded text from an OSC 52 write.
    ClipboardWrite(String),
    /// An OSC 52 write did not fit the parser's buffer and was dropped.
    ClipboardTooLarge,
    CommandFinished {
        command: String,
        exit_code: Option<i32>,
        duration: Duration,
    },
}

/// Header text for the last command: failures always show, successes only when
/// they took long enough for the time to be interesting.
pub fn result_label((code, took): (Option<i32>, Duration)) -> Option<String> {
    match code? {
        0 => (took >= Duration::from_secs(3)).then(|| format!("✓ {}", format_duration(took))),
        code => Some(format!("✗ exit {code}")),
    }
}

/// Compact human duration: `850ms`, `4.2s`, `45s`, `2m 03s`, `1h 02m`.
pub fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1000 {
        return format!("{millis}ms");
    }
    let secs = duration.as_secs();
    if secs < 10 {
        return format!("{:.1}s", millis as f64 / 1000.0);
    }
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3600 {
        return format!("{}m {:02}s", secs / 60, secs % 60);
    }
    format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
}

/// Longest command kept whole. Longer ones are cut one character past this, so
/// callers can tell and avoid offering a truncated command for reuse.
pub const COMMAND_MAX: usize = 4096;

/// Decode text reported by the zsh hooks, which send newlines as
/// U+2028 and semicolons as U+2029 (vte drops OSC text after 16 parameters).
pub fn decode_shell_text(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{2028}' => '\n',
            '\u{2029}' => ';',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// Strip control characters and cap the length of program-supplied text that
/// ends up in native UI (notifications, toasts).
pub fn sanitize_text(text: &str, max_chars: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_label_shows_failures_and_slow_successes() {
        let label = |code, secs| result_label((code, Duration::from_secs(secs)));
        assert_eq!(label(Some(2), 0).as_deref(), Some("✗ exit 2"));
        assert_eq!(label(Some(0), 5).as_deref(), Some("✓ 5.0s"));
        assert_eq!(label(Some(0), 1), None);
        assert_eq!(label(None, 9), None);
    }

    #[test]
    fn durations_are_compact() {
        assert_eq!(format_duration(Duration::from_millis(850)), "850ms");
        assert_eq!(format_duration(Duration::from_millis(4200)), "4.2s");
        assert_eq!(format_duration(Duration::from_secs(45)), "45s");
        assert_eq!(format_duration(Duration::from_secs(123)), "2m 03s");
        assert_eq!(format_duration(Duration::from_secs(3720)), "1h 02m");
    }

    #[test]
    fn sanitize_removes_controls_and_truncates() {
        assert_eq!(sanitize_text("a\x1b[31mb\nc", 100), "a [31mb c");
        assert_eq!(sanitize_text("  hello  ", 3), "hel");
    }

    #[test]
    fn failure_requires_a_nonzero_status() {
        let mut mark = PromptMark::new(3);
        assert!(!mark.failed());
        mark.state = MarkState::Finished(Some(1));
        assert!(mark.failed());
        mark.state = MarkState::Finished(Some(0));
        assert!(!mark.failed());
        mark.state = MarkState::Finished(None);
        assert!(!mark.failed());
    }
}
