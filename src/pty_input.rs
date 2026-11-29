//! Bounded PTY input queue. A child that stops reading cannot block the UI.
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex};

pub const MAX_PENDING_BYTES: usize = 16 * 1024 * 1024;
const MAX_PENDING_OPERATIONS: usize = 1024;

#[derive(Default)]
struct State {
    queue: VecDeque<Vec<u8>>,
    bytes: usize,
    closed: bool,
    error: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
}

pub struct Input {
    shared: Arc<Shared>,
}

impl Input {
    pub fn spawn(mut writer: Box<dyn Write + Send>) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        std::thread::spawn(move || {
            loop {
                let bytes = {
                    let mut state = worker.state.lock().unwrap();
                    while state.queue.is_empty() && !state.closed {
                        state = worker.ready.wait(state).unwrap();
                    }
                    if state.closed {
                        return;
                    }
                    state.queue.pop_front().unwrap()
                };
                let result = writer.write_all(&bytes).and_then(|_| writer.flush());
                let mut state = worker.state.lock().unwrap();
                state.bytes = state.bytes.saturating_sub(bytes.len());
                if let Err(error) = result {
                    state.error = Some(error.to_string());
                    state.closed = true;
                    state.queue.clear();
                    state.bytes = 0;
                    return;
                }
            }
        });
        Self { shared }
    }

    /// Enqueue the complete operation atomically, including paste wrappers.
    /// Saturation rejects the entire operation; it never sends a partial paste.
    pub fn send(&self, bytes: &[u8]) -> io::Result<()> {
        let mut state = self.shared.state.lock().unwrap();
        if state.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                state.error.as_deref().unwrap_or("PTY input closed"),
            ));
        }
        if bytes.len() > MAX_PENDING_BYTES.saturating_sub(state.bytes)
            || state.queue.len() >= MAX_PENDING_OPERATIONS
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "PTY input queue is full; wait for the command to read input",
            ));
        }
        if !bytes.is_empty() {
            state.bytes += bytes.len();
            state.queue.push_back(bytes.to_vec());
            self.shared.ready.notify_one();
        }
        Ok(())
    }

    pub fn pending_bytes(&self) -> usize {
        self.shared.state.lock().unwrap().bytes
    }

    pub fn close(&self) {
        let mut state = self.shared.state.lock().unwrap();
        state.closed = true;
        state.queue.clear();
        state.bytes = 0;
        self.shared.ready.notify_one();
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct PausedWriter {
        started: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
        received: mpsc::Sender<Vec<u8>>,
    }
    impl Write for PausedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.started.send(()).unwrap();
            self.resume.recv().unwrap();
            self.received.send(bytes.to_vec()).unwrap();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn blocked_child_does_not_block_enqueue_or_exceed_the_budget() {
        let (started_tx, started_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let (received_tx, received_rx) = mpsc::channel();
        let input = Input::spawn(Box::new(PausedWriter {
            started: started_tx,
            resume: resume_rx,
            received: received_tx,
        }));
        input.send(b"first").unwrap();
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        input.send(b"next").unwrap();
        assert_eq!(input.pending_bytes(), 9);
        let large_paste = vec![b'x'; MAX_PENDING_BYTES];
        assert_eq!(
            input.send(&large_paste).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            input.pending_bytes(),
            9,
            "a rejected paste must not be partially queued"
        );
        for _ in 1..MAX_PENDING_OPERATIONS {
            input.send(b"x").unwrap();
        }
        assert_eq!(
            input.send(b"x").unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "many tiny writes must also have a bounded operation count"
        );
        input.close();
        resume_tx.send(()).unwrap();
        assert_eq!(
            received_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            b"first"
        );
        assert_eq!(
            input.send(b"closed").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
