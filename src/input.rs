//! Pure terminal input encoding, shared by native input and protocol tests.

#[derive(Clone, Copy, Debug, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Modifiers {
    pub fn parameter(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Text(String),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Function(u8),
}

pub fn encode(key: &Key, mods: Modifiers, application_cursor: bool, kitty_flags: u8) -> Vec<u8> {
    let m = mods.parameter();
    let kitty = kitty_flags & 1 != 0;
    let codepoint = match key {
        Key::Enter => Some(13),
        Key::Tab => Some(9),
        Key::Backspace => Some(127),
        Key::Escape => Some(27),
        Key::Text(text) if text.chars().count() == 1 => text.chars().next().map(|c| c as u32),
        _ => None,
    };
    if kitty
        && let Some(code) = codepoint
        && (mods.ctrl
            || mods.alt
            || matches!(key, Key::Escape)
            || (mods.shift && matches!(key, Key::Enter | Key::Tab | Key::Backspace)))
    {
        return format!("\x1b[{code};{m}u").into_bytes();
    }
    // Conventional macOS word movement in the legacy protocol.
    if !kitty && mods.alt && !mods.ctrl {
        match key {
            Key::Left => return b"\x1bb".to_vec(),
            Key::Right => return b"\x1bf".to_vec(),
            Key::Delete => return b"\x1bd".to_vec(),
            _ => {}
        }
    }
    let cursor = match key {
        Key::Up => Some('A'),
        Key::Down => Some('B'),
        Key::Right => Some('C'),
        Key::Left => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        _ => None,
    };
    if let Some(final_byte) = cursor {
        return if m != 1 {
            format!("\x1b[1;{m}{final_byte}")
        } else if application_cursor {
            format!("\x1bO{final_byte}")
        } else {
            format!("\x1b[{final_byte}")
        }
        .into_bytes();
    }
    let tilde = match key {
        Key::Insert => Some(2),
        Key::Delete => Some(3),
        Key::PageUp => Some(5),
        Key::PageDown => Some(6),
        Key::Function(n @ 5..=12) => Some([15, 17, 18, 19, 20, 21, 23, 24][(*n - 5) as usize]),
        _ => None,
    };
    if let Some(n) = tilde {
        return if m == 1 {
            format!("\x1b[{n}~")
        } else {
            format!("\x1b[{n};{m}~")
        }
        .into_bytes();
    }
    if let Key::Function(n @ 1..=4) = key {
        let c = char::from(b'P' + n - 1);
        return if m == 1 {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[1;{m}{c}")
        }
        .into_bytes();
    }
    let mut bytes = match key {
        // A legacy newline remains usable in shells without Kitty negotiation.
        Key::Enter if mods.shift => vec![b'\n'],
        Key::Enter => vec![b'\r'],
        Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        Key::Tab => vec![b'\t'],
        Key::Backspace => vec![0x7f],
        Key::Escape => vec![0x1b],
        Key::Text(text) if mods.ctrl => {
            let control = text.chars().next().and_then(|c| match c {
                ' ' | '@' | '2' => Some(0),
                '[' | '3' => Some(27),
                '\\' | '4' => Some(28),
                ']' | '5' => Some(29),
                '^' | '6' => Some(30),
                '_' | '7' | '/' => Some(31),
                '?' | '8' => Some(127),
                c if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase() as u8 - b'a' + 1),
                _ => None,
            });
            control.into_iter().collect()
        }
        Key::Text(text) => text.as_bytes().to_vec(),
        _ => Vec::new(),
    };
    if mods.alt && !bytes.is_empty() {
        bytes.insert(0, 0x1b);
    }
    bytes
}

/// Left (negative) or right key presses that take the cursor `cells` columns
/// away inside an edited `line`. Wide characters are one press; the walk stops
/// at the ends of the line and at embedded newlines.
pub fn cursor_steps(line: &str, cursor: usize, cells: i64) -> i64 {
    use unicode_width::UnicodeWidthChar;
    let chars: Vec<char> = line.chars().collect();
    let cursor = cursor.min(chars.len());
    let width = |c: &char| c.width().unwrap_or(0) as i64;
    let mut left = cells.abs();
    let mut steps = 0;
    if cells > 0 {
        for c in chars[cursor..].iter().take_while(|c| **c != '\n') {
            left -= width(c);
            if left < 0 {
                break;
            }
            steps += 1;
        }
        steps
    } else {
        for c in chars[..cursor].iter().rev().take_while(|c| **c != '\n') {
            if left <= 0 {
                break;
            }
            left -= width(c);
            steps -= 1;
        }
        steps
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseMode {
    #[default]
    Off,
    Press,
    Drag,
    Any,
}

pub fn mouse_motion(
    mode: MouseMode,
    sgr: bool,
    held: Option<u32>,
    row: usize,
    col: usize,
    mods: Modifiers,
) -> Option<Vec<u8>> {
    if mode == MouseMode::Off
        || mode == MouseMode::Press
        || (mode == MouseMode::Drag && held.is_none())
    {
        return None;
    }
    Some(mouse_report(
        sgr,
        32 + held.unwrap_or(3),
        true,
        row,
        col,
        mods,
    ))
}

pub fn mouse_report(
    sgr: bool,
    button: u32,
    pressed: bool,
    row: usize,
    col: usize,
    mods: Modifiers,
) -> Vec<u8> {
    let modifiers = 4 * u32::from(mods.shift) + 8 * u32::from(mods.alt) + 16 * u32::from(mods.ctrl);
    if sgr {
        format!(
            "\x1b[<{};{};{}{}",
            button + modifiers,
            col + 1,
            row + 1,
            if pressed { 'M' } else { 'm' }
        )
        .into_bytes()
    } else {
        vec![
            0x1b,
            b'[',
            b'M',
            (32 + if pressed { button } else { 3 } + modifiers).min(255) as u8,
            (33 + col).min(255) as u8,
            (33 + row).min(255) as u8,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_steps_count_characters_and_stop_at_the_line_ends() {
        assert_eq!(cursor_steps("hello", 5, -3), -3);
        assert_eq!(cursor_steps("hello", 0, 2), 2);
        assert_eq!(cursor_steps("hello", 2, 40), 3);
        assert_eq!(cursor_steps("hello", 2, -40), -2);
        // Either half of a wide character lands on it.
        assert_eq!(cursor_steps("日本語", 0, 4), 2);
        assert_eq!(cursor_steps("日本語", 0, 5), 2);
        assert_eq!(cursor_steps("日本語", 3, -2), -1);
        assert_eq!(cursor_steps("日本語", 3, -1), -1);
        assert_eq!(cursor_steps("a\nbc", 4, -9), -2);
        assert_eq!(cursor_steps("", 0, 7), 0);
    }
    #[test]
    fn modified_keys_and_legacy_controls_keep_their_identity() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(encode(&Key::Left, ctrl, false, 0), b"\x1b[1;5D");
        for (text, byte) in [
            ("[", 27),
            ("\\", 28),
            ("]", 29),
            ("^", 30),
            (" ", 0),
            ("c", 3),
        ] {
            assert_eq!(encode(&Key::Text(text.into()), ctrl, false, 0), vec![byte]);
        }
        assert_eq!(
            encode(&Key::Function(1), Modifiers::default(), false, 0),
            b"\x1bOP"
        );
        assert_eq!(encode(&Key::Function(12), ctrl, false, 0), b"\x1b[24;5~");
    }
    #[test]
    fn kitty_encoding_requires_negotiation() {
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(encode(&Key::Enter, shift, false, 0), b"\n");
        assert_eq!(encode(&Key::Enter, shift, false, 1), b"\x1b[13;2u");
        assert_eq!(encode(&Key::Up, Modifiers::default(), true, 0), b"\x1bOA");
    }
    #[test]
    fn mouse_modes_distinguish_drag_and_hover() {
        let mods = Modifiers::default();
        assert!(mouse_motion(MouseMode::Press, true, Some(0), 2, 3, mods).is_none());
        assert!(mouse_motion(MouseMode::Drag, true, None, 2, 3, mods).is_none());
        assert_eq!(
            mouse_motion(MouseMode::Drag, true, Some(0), 2, 3, mods).unwrap(),
            b"\x1b[<32;4;3M"
        );
        assert_eq!(
            mouse_motion(MouseMode::Any, true, None, 2, 3, mods).unwrap(),
            b"\x1b[<35;4;3M"
        );
    }
}
