use serde::{Deserialize, Serialize};
use std::sync::{Arc, Condvar, Mutex};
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

/// Writes program-supplied clipboard text away from the event loop. Only the
/// newest text waits, so a flood of writes cannot stall input or pile up.
pub struct Writer {
    slot: Arc<(Mutex<Option<String>>, Condvar)>,
}

impl Writer {
    pub fn new(mut write: impl FnMut(&str) + Send + 'static) -> Self {
        let slot = Arc::new((Mutex::new(None::<String>), Condvar::new()));
        let shared = Arc::clone(&slot);
        let _ = std::thread::Builder::new()
            .name("clipboard-write".into())
            .spawn(move || {
                let (pending, ready) = &*shared;
                loop {
                    let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
                    let text = loop {
                        match guard.take() {
                            Some(text) => break text,
                            None => guard = ready.wait(guard).unwrap_or_else(|e| e.into_inner()),
                        }
                    };
                    drop(guard);
                    write(&text);
                }
            });
        Self { slot }
    }

    pub fn send(&self, text: String) {
        *self.slot.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
        self.slot.1.notify_one();
    }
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
    fn slow_clipboard_writes_keep_only_the_newest_text() {
        let (started, on_start) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let writer = Writer::new(move |text| {
            started.send(text.to_string()).unwrap();
            let _ = gate.recv();
        });
        let next = || on_start.recv_timeout(Duration::from_secs(5)).unwrap();
        writer.send("first".into());
        assert_eq!(next(), "first");
        for n in 0..100 {
            writer.send(format!("{n}"));
        }
        release.send(()).unwrap();
        assert_eq!(next(), "99");
        release.send(()).unwrap();
        assert!(on_start.recv_timeout(Duration::from_millis(50)).is_err());
    }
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
