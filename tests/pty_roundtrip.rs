#![cfg(unix)]
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::Read;
use std::time::{Duration, Instant};

#[test]
fn large_binary_input_round_trips_through_a_real_pty() {
    let pair = native_pty_system()
        .openpty(PtySize {
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new("/bin/sh");
    command.args(["-c", "stty raw -echo; printf READY; exec cat"]);
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let input = term::pty_input::Input::spawn(pair.master.take_writer().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let reader_thread = std::thread::spawn(move || {
        let mut bytes = [0; 16384];
        while let Ok(count) = reader.read(&mut bytes) {
            if count == 0 || tx.send(bytes[..count].to_vec()).is_err() {
                break;
            }
        }
    });
    let result = (|| -> Result<(), String> {
        let mut ready = Vec::new();
        while ready.len() < 5 {
            ready.extend(
                rx.recv_timeout(Duration::from_secs(10))
                    .map_err(|e| e.to_string())?,
            );
        }
        if ready != b"READY" {
            return Err(format!("unexpected startup: {ready:?}"));
        }
        let paste: Vec<_> = (0..1024 * 1024).map(|i| (i % 256) as u8).collect();
        let started = Instant::now();
        input.send(&paste).map_err(|e| e.to_string())?;
        eprintln!("1 MiB input enqueue: {:?}", started.elapsed());
        let mut output = Vec::new();
        while output.len() < paste.len() {
            output.extend(
                rx.recv_timeout(Duration::from_secs(10))
                    .map_err(|e| e.to_string())?,
            );
        }
        if paste != output {
            return Err("PTY changed or dropped input bytes".into());
        }
        Ok(())
    })();
    input.close();
    let _ = child.kill();
    let _ = child.wait();
    drop(rx);
    drop(pair.master);
    reader_thread.join().unwrap();
    result.unwrap();
}
