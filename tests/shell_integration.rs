#![cfg(unix)]
//! Drives a real zsh through the generated bootstrap files and checks that the
//! terminal model derives prompt marks, exit codes, durations and notifications
//! from the shell-integration escape sequences.
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use term::semantic::{MarkState, TerminalEvent};
use term::shell::{ShellTools, build_shell_env_plan, write_shell_bootstrap_files};
use term::terminal::Terminal;

struct Session {
    terminal: Terminal,
    output: Receiver<Vec<u8>>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    _home: tempfile::TempDir,
}

impl Session {
    fn start(cols: usize, rows: usize) -> Option<Self> {
        if !PathBuf::from("/usr/bin/zsh").exists() && !PathBuf::from("/bin/zsh").exists() {
            eprintln!("zsh is not installed; skipping");
            return None;
        }
        let home = tempfile::tempdir().unwrap();
        // macOS temp directories sit behind a symlink; zsh only shortens the
        // prompt to `~` when HOME matches the resolved working directory.
        let home_path = home.path().canonicalize().unwrap();
        let zdotdir = home_path.join("zdotdir");
        let plan = build_shell_env_plan(
            home_path.to_str().unwrap(),
            &ShellTools::default(),
            &zdotdir,
            true,
            true,
        );
        write_shell_bootstrap_files(&zdotdir, &plan.files).unwrap();
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: rows as u16,
                cols: cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new("zsh");
        command.arg("-l");
        command.env_clear();
        command.env("HOME", &home_path);
        command.env("PATH", std::env::var("PATH").unwrap_or_default());
        command.env("TERM", "xterm-256color");
        command.env("LANG", "C.UTF-8");
        command.cwd(&home_path);
        for (key, value) in &plan.env {
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let (tx, output) = channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        // Keep the master alive for the lifetime of the session.
        std::mem::forget(pair.master);
        Some(Self {
            terminal: Terminal::new(cols, rows),
            output,
            writer,
            child,
            _home: home,
        })
    }

    fn pump_until(&mut self, what: &str, done: impl Fn(&Terminal) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(&self.terminal) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for {what}");
            if let Ok(bytes) = self
                .output
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                self.terminal.process(&bytes);
            }
        }
    }

    fn send(&mut self, text: &str) {
        self.writer.write_all(text.as_bytes()).unwrap();
        self.writer.flush().unwrap();
    }

    fn row_text(&self, grid_row: i64) -> String {
        let state = &self.terminal.state;
        let row = if grid_row < 0 {
            state
                .scrollback
                .get((state.scrollback.len() as i64 + grid_row) as usize)
        } else {
            state.grid.get(grid_row as usize)
        };
        row.map(|cells| {
            cells
                .iter()
                .map(|c| c.c)
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .unwrap_or_default()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn finished(term: &Terminal, count: usize) -> bool {
    term.state
        .marks
        .iter()
        .filter(|mark| matches!(mark.state, MarkState::Finished(_)))
        .count()
        >= count
        && term
            .state
            .marks
            .back()
            .is_some_and(|m| m.state == MarkState::Prompt)
}

#[test]
fn real_zsh_reports_prompts_commands_exit_codes_and_output_ranges() {
    let Some(mut session) = Session::start(60, 24) else {
        return;
    };
    session.pump_until("the first prompt", |t| {
        t.state
            .marks
            .back()
            .is_some_and(|m| m.state == MarkState::Prompt)
    });
    session.send("echo hello-marks\n");
    session.pump_until("echo to finish", |t| finished(t, 1));
    session.send("false\n");
    session.pump_until("false to finish", |t| finished(t, 2));
    session.send("printf 'no newline'\n");
    session.pump_until("printf to finish", |t| finished(t, 3));
    session.send("sleep 1.2; echo slow\n");
    session.pump_until("sleep to finish", |t| finished(t, 4));

    let state = &session.terminal.state;
    let marks: Vec<_> = state.marks.iter().cloned().collect();
    assert!(marks.len() >= 5, "{marks:#?}");
    let commands: Vec<_> = marks
        .iter()
        .filter(|m| matches!(m.state, MarkState::Finished(_)))
        .collect();
    assert_eq!(commands[0].command, "echo hello-marks");
    assert_eq!(commands[0].state, MarkState::Finished(Some(0)));
    assert_eq!(commands[1].command, "false");
    assert_eq!(commands[1].state, MarkState::Finished(Some(1)));
    assert_eq!(commands[2].command, "printf 'no newline'");
    assert!(
        commands[3].duration.unwrap() >= Duration::from_millis(1000),
        "{:?}",
        commands[3].duration
    );

    // The prompt mark is the row that actually shows the typed command, the
    // output range covers exactly the command's output, and the next prompt
    // starts below it.
    let echo = commands[0];
    let prompt_row = state.grid_row_of(echo.row);
    assert!(
        session.row_text(prompt_row).contains("echo hello-marks"),
        "prompt row {prompt_row}: {:?}",
        session.row_text(prompt_row)
    );
    let ((start, _), (end, _)) = state.output_range(echo).expect("echo printed output");
    assert_eq!(start, end);
    assert_eq!(session.row_text(start), "hello-marks");

    // `false` printed nothing.
    assert!(state.output_range(commands[1]).is_none());

    // A command without a trailing newline keeps its output on one row even
    // though zsh then draws the next prompt on a fresh line.
    let ((start, _), (end, _)) = state.output_range(commands[2]).expect("printf output");
    assert_eq!(start, end);
    // zsh marks the partial line with `%` (`#` for root).
    assert!(["no newline%", "no newline#"].contains(&session.row_text(start).as_str()));
    let next_prompt = state.grid_row_of(marks[3].row);
    assert!(
        next_prompt > end,
        "prompt {next_prompt} must follow output row {end}"
    );

    let events = session.terminal.state.take_events();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TerminalEvent::CommandFinished { .. }))
            .count(),
        4
    );
}

#[test]
fn real_zsh_marks_survive_a_resize_and_reflow() {
    let Some(mut session) = Session::start(60, 24) else {
        return;
    };
    session.pump_until("the first prompt", |t| {
        t.state
            .marks
            .back()
            .is_some_and(|m| m.state == MarkState::Prompt)
    });
    session.send("echo a-very-long-output-line-that-will-wrap-at-narrow-widths\n");
    session.pump_until("echo to finish", |t| finished(t, 1));
    session.terminal.resize(20, 24);
    let state = &session.terminal.state;
    let mark = state
        .marks
        .iter()
        .find(|m| m.command.starts_with("echo"))
        .expect("mark survives reflow")
        .clone();
    assert!(
        session
            .row_text(state.grid_row_of(mark.row))
            .contains("echo"),
        "{:?}",
        session.row_text(state.grid_row_of(mark.row))
    );
    let ((start, _), (end, _)) = state.output_range(&mark).unwrap();
    let text: String = (start..=end).map(|r| session.row_text(r)).collect();
    assert_eq!(
        text,
        "a-very-long-output-line-that-will-wrap-at-narrow-widths"
    );
    assert!(end > start, "output wrapped over several rows");
}

#[test]
fn real_zsh_commands_with_many_semicolons_are_reported_whole() {
    let Some(mut session) = Session::start(60, 24) else {
        return;
    };
    session.pump_until("the first prompt", |t| {
        t.state
            .marks
            .back()
            .is_some_and(|m| m.state == MarkState::Prompt)
    });
    let command = vec![":"; 20].join("; ");
    session.send(&command);
    session.pump_until("the edited line", |t| t.state.input_buffer == command);
    session.send("\n");
    session.pump_until("the command to finish", |t| finished(t, 1));
    assert_eq!(session.terminal.state.marks[0].command, command);
}
