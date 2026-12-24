//! Desktop-notification policy and the (injection-safe) macOS delivery command.
use std::time::{Duration, Instant};

use crate::semantic::sanitize_text;

pub const TITLE_MAX: usize = 80;
pub const BODY_MAX: usize = 240;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
}

impl Notification {
    pub fn new(title: &str, body: &str) -> Self {
        Self {
            title: sanitize_text(title, TITLE_MAX),
            body: sanitize_text(body, BODY_MAX),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub enabled: bool,
    pub after: Duration,
}

/// Caps how often program output can raise native notifications: each one
/// starts a helper process, and a loop could otherwise start thousands.
#[derive(Debug, Default)]
pub struct Limiter {
    recent: std::collections::VecDeque<Instant>,
}

impl Limiter {
    const BURST: usize = 4;
    const WINDOW: Duration = Duration::from_secs(10);

    pub fn allow(&mut self, now: Instant) -> bool {
        self.recent
            .retain(|sent| now.saturating_duration_since(*sent) < Self::WINDOW);
        let allowed = self.recent.len() < Self::BURST;
        if allowed {
            self.recent.push_back(now);
        }
        allowed
    }
}

/// What to tell the user about a finished command, or `None` if it was quick,
/// interrupted by the user, or notifications are off.
pub fn command_finished(
    policy: Policy,
    command: &str,
    exit_code: Option<i32>,
    duration: Option<Duration>,
) -> Option<Notification> {
    if !policy.enabled {
        return None;
    }
    let duration = duration?;
    if duration < policy.after {
        return None;
    }
    // 130 = SIGINT: the user pressed Ctrl-C, so they are already looking.
    if exit_code == Some(130) {
        return None;
    }
    let took = crate::semantic::format_duration(duration);
    let command = if command.trim().is_empty() {
        "Command"
    } else {
        command.trim()
    };
    let title = match exit_code {
        Some(0) | None => "Command finished".to_string(),
        Some(code) => format!("Command failed (exit {code})"),
    };
    Some(Notification::new(&title, &format!("{command} — {took}")))
}

/// Arguments for `/usr/bin/osascript`. Title and body travel as `argv`
/// items, never as script text, so program output cannot inject AppleScript.
pub fn osascript_args(notification: &Notification) -> Vec<String> {
    vec![
        "-e".into(),
        "on run argv".into(),
        "-e".into(),
        "display notification (item 2 of argv) with title (item 1 of argv)".into(),
        "-e".into(),
        "end run".into(),
        "--".into(),
        notification.title.clone(),
        notification.body.clone(),
    ]
}

#[cfg(target_os = "macos")]
pub fn send(notification: &Notification) {
    let _ = crate::links::launch("/usr/bin/osascript", &osascript_args(notification));
}

#[cfg(not(target_os = "macos"))]
pub fn send(_notification: &Notification) {}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: Policy = Policy {
        enabled: true,
        after: Duration::from_secs(10),
    };

    #[test]
    fn a_notification_loop_is_capped_and_recovers() {
        let mut limiter = Limiter::default();
        let start = Instant::now();
        let sent = (0..1000).filter(|_| limiter.allow(start)).count();
        assert_eq!(sent, 4);
        assert!(!limiter.allow(start + Duration::from_secs(9)));
        assert!(limiter.allow(start + Duration::from_secs(10)));
    }

    #[test]
    fn only_long_commands_notify() {
        assert!(command_finished(POLICY, "ls", Some(0), Some(Duration::from_secs(2))).is_none());
        let long = command_finished(
            POLICY,
            "cargo build",
            Some(0),
            Some(Duration::from_secs(75)),
        )
        .unwrap();
        assert_eq!(long.title, "Command finished");
        assert_eq!(long.body, "cargo build — 1m 15s");
    }

    #[test]
    fn failures_carry_the_exit_code_and_ctrl_c_stays_quiet() {
        let failed =
            command_finished(POLICY, "make", Some(2), Some(Duration::from_secs(30))).unwrap();
        assert_eq!(failed.title, "Command failed (exit 2)");
        assert!(
            command_finished(POLICY, "sleep 99", Some(130), Some(Duration::from_secs(30)))
                .is_none()
        );
    }

    #[test]
    fn disabled_or_untimed_commands_never_notify() {
        let off = Policy {
            enabled: false,
            ..POLICY
        };
        assert!(command_finished(off, "x", Some(0), Some(Duration::from_secs(99))).is_none());
        assert!(command_finished(POLICY, "x", Some(0), None).is_none());
    }

    #[test]
    fn text_is_sanitised_and_truncated() {
        let note = Notification::new("a\x1b[31mb\nc", &"x".repeat(1000));
        assert!(!note.title.contains(|c: char| c.is_control()));
        assert!(note.body.chars().count() <= BODY_MAX);
    }

    #[test]
    fn script_text_never_contains_program_output() {
        let note = Notification::new("t\" & do shell script \"rm -rf ~", "b\" quit");
        let args = osascript_args(&note);
        let script: Vec<&String> = args.iter().take(6).collect();
        assert!(script.iter().all(|s| !s.contains("rm -rf")));
        assert!(args.last().unwrap().contains("quit"));
        assert_eq!(args[6], "--");
    }
}
