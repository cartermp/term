//! Portable replay format shared with the recorder and independent oracle.
use crate::terminal::{Terminal, TerminalState};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::io::BufRead;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub rows: Vec<String>,
    pub cursor: [usize; 2],
}

pub fn screen(state: &TerminalState) -> Screen {
    Screen {
        rows: state
            .grid
            .iter()
            .map(|row| {
                row.iter()
                    .filter(|cell| !cell.is_wide_continuation())
                    .fold(String::new(), |mut text, cell| {
                        text.push(cell.c);
                        text.extend(cell.combining_chars());
                        text
                    })
                    .trim_end()
                    .to_owned()
            })
            .collect(),
        cursor: [state.cursor_row, state.cursor_col],
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    Resize {
        cols: usize,
        rows: usize,
    },
    Output {
        data_base64: String,
    },
    Checkpoint {
        expected: Option<Screen>,
    },
    #[serde(other)]
    Ignore,
}

pub fn replay(reader: impl BufRead) -> Result<Vec<Screen>, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(80, 24);
    let mut screens = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let event: Event = serde_json::from_str(&line)
            .map_err(|error| format!("trace line {}: {error}", index + 1))?;
        match event {
            Event::Resize { cols, rows } => {
                if !(1..=1000).contains(&cols) || !(1..=500).contains(&rows) {
                    return Err(format!("invalid trace dimensions at line {}", index + 1).into());
                }
                terminal.resize(cols, rows);
            }
            Event::Output { data_base64 } => {
                let bytes = base64::engine::general_purpose::STANDARD.decode(data_base64)?;
                terminal.process(&bytes);
                terminal.state.pending_responses.clear();
            }
            Event::Checkpoint { expected } => {
                let actual = screen(&terminal.state);
                if let Some(expected) = expected
                    && expected != actual
                {
                    return Err(format!(
                        "checkpoint at line {}: expected {expected:?}, got {actual:?}",
                        index + 1
                    )
                    .into());
                }
                screens.push(actual);
            }
            Event::Ignore => {}
        }
    }
    if screens.is_empty() {
        screens.push(screen(&terminal.state));
    }
    Ok(screens)
}
