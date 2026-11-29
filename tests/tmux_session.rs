#![cfg(unix)]
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::process::Command;
use std::time::{Duration, Instant};

struct Server {
    program: String,
    socket: String,
}
impl Server {
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(["-L", &self.socket]);
        cmd
    }
    fn output(&self, args: &[&str]) -> String {
        let output = self.command().args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.command().arg("kill-server").output();
    }
}

fn attach(server: &Server, create: bool) -> Box<dyn portable_pty::Child + Send + Sync> {
    use std::io::Read;
    let pair = native_pty_system()
        .openpty(PtySize {
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(&server.program);
    command.args(["-L", &server.socket, "-f", "/dev/null"]);
    if create {
        command.args([
            "new-session",
            "-A",
            "-s",
            "persistent",
            "-e",
            "TERM_TEST_MARKER=passed",
            "/bin/sh",
            "-c",
            "while :; do sleep 60; done",
        ]);
    } else {
        command.args(["attach-session", "-t", "persistent"]);
    }
    command.env("TERM", "xterm-256color");
    let mut reader = pair.master.try_clone_reader().unwrap();
    let child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    std::thread::spawn(move || {
        let _master = pair.master;
        let mut bytes = [0; 8192];
        while let Ok(n) = reader.read(&mut bytes) {
            if n == 0 {
                break;
            }
        }
    });
    child
}

#[test]
#[ignore = "requires tmux; CI explicitly runs this after installing it"]
fn tmux_keeps_the_same_pane_process_after_client_reconnection() {
    let server = Server {
        program: std::env::var("TERM_TEST_TMUX").unwrap_or_else(|_| "tmux".into()),
        socket: format!(
            "term-test-{}-{}",
            std::process::id(),
            term::session::now_ms()
        ),
    };
    let mut client = attach(&server, true);
    let start = Instant::now();
    while !server
        .command()
        .args(["has-session", "-t", "persistent"])
        .output()
        .unwrap()
        .status
        .success()
    {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "tmux session did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = server.output(&["display-message", "-p", "-t", "persistent", "#{pane_pid}"]);
    assert_eq!(
        server.output(&["show-environment", "-t", "persistent", "TERM_TEST_MARKER"]),
        "TERM_TEST_MARKER=passed"
    );
    client.kill().unwrap();
    let _ = client.wait();
    assert_eq!(
        server.output(&["display-message", "-p", "-t", "persistent", "#{pane_pid}"]),
        pid
    );
    let mut next = attach(&server, false);
    let next_pid = next.process_id().unwrap().to_string();
    let start = Instant::now();
    while !server
        .output(&["list-clients", "-t", "persistent", "-F", "#{client_pid}"])
        .lines()
        .any(|pid| pid == next_pid)
    {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "second client did not reattach"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        server.output(&["display-message", "-p", "-t", "persistent", "#{pane_pid}"]),
        pid
    );
    next.kill().unwrap();
    let _ = next.wait();
}
