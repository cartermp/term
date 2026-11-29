use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadPolicy {
    Deny,
    #[default]
    Paste,
    Always,
}

/// An OSC 52 read is allowed once, shortly after a user presses Ctrl+V in
/// this pane. Ordinary terminal output never grants clipboard access.
#[derive(Default)]
pub struct Access {
    paste_deadline: Option<Instant>,
}

impl Access {
    pub fn arm_paste(&mut self, now: Instant) {
        self.paste_deadline = Some(now + Duration::from_secs(1));
    }
    pub fn revoke(&mut self) {
        self.paste_deadline = None;
    }
    pub fn consume_read(&mut self, policy: ReadPolicy, now: Instant) -> bool {
        let paste = self
            .paste_deadline
            .take()
            .is_some_and(|deadline| now < deadline);
        match policy {
            ReadPolicy::Deny => false,
            ReadPolicy::Paste => paste,
            ReadPolicy::Always => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_cannot_read_clipboard_without_a_recent_one_shot_paste() {
        let now = Instant::now();
        let mut access = Access::default();
        assert!(!access.consume_read(ReadPolicy::Paste, now));
        access.arm_paste(now);
        assert!(access.consume_read(ReadPolicy::Paste, now));
        assert!(!access.consume_read(ReadPolicy::Paste, now));
        access.arm_paste(now);
        assert!(!access.consume_read(ReadPolicy::Paste, now + Duration::from_secs(1)));
        access.arm_paste(now);
        access.revoke();
        assert!(!access.consume_read(ReadPolicy::Paste, now));
    }
    #[test]
    fn explicit_policy_overrides_gestures_without_changing_the_default() {
        let now = Instant::now();
        let mut access = Access::default();
        assert_eq!(ReadPolicy::default(), ReadPolicy::Paste);
        access.arm_paste(now);
        assert!(!access.consume_read(ReadPolicy::Deny, now));
        assert!(access.consume_read(ReadPolicy::Always, now));
    }
}
