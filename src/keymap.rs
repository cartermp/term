//! Actions, key chords and the user-configurable key map.
use std::collections::{BTreeMap, HashMap};

use crate::layout::Direction;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    NewTab,
    ReopenTab,
    ClosePane,
    PrevTab,
    NextTab,
    SelectTab(u8),
    SplitRight,
    SplitDown,
    FocusPane(Direction),
    ResizePane(Direction),
    SwapPane(Direction),
    ToggleZoomPane,
    EqualizePanes,
    RotatePanes,
    ToggleBroadcast,
    ToggleDimInactive,
    Copy,
    Paste,
    SelectAll,
    Find,
    FindNext,
    FindPrevious,
    RenamePane,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    ScrollPageUp,
    ScrollPageDown,
    ScrollToTop,
    ScrollToBottom,
    ClearScrollback,
    PrevPrompt,
    NextPrompt,
    SelectLastOutput,
    CopyLastOutput,
    CommandPalette,
    HistoryPicker,
    QuickSelect,
    OpacityUp,
    OpacityDown,
    ToggleFullscreen,
    ToggleAlwaysOnTop,
    ExportScrollback,
    OpenScrollback,
    ToggleCopyOnSelect,
    ToggleNotifications,
    /// Insert the given bytes into the active pane, as if typed.
    SendText(String),
    /// Internal (context menu): put text on the clipboard.
    CopyText(String),
    /// Internal (context menu): open an http(s) URL.
    OpenLink(String),
    /// Internal (context menu): open or reveal an existing file.
    OpenPath {
        path: std::path::PathBuf,
        line: Option<u32>,
        col: Option<u32>,
        reveal: bool,
    },
    /// Internal (history picker): replace the command line without running it.
    InsertCommand(String),
    /// Ctrl-key style shell editing shortcuts kept from the original bindings.
    LineStart,
    LineEnd,
    ClearLine,
    KillToEnd,
}

/// Actions that appear in the command palette, in display order, with their
/// config name and title.
pub const CATALOG: &[(&str, &str, Action)] = &[
    ("new_tab", "New Tab", Action::NewTab),
    ("reopen_tab", "Reopen Closed Tab", Action::ReopenTab),
    ("close_pane", "Close Pane or Tab", Action::ClosePane),
    ("prev_tab", "Previous Tab", Action::PrevTab),
    ("next_tab", "Next Tab", Action::NextTab),
    ("split_right", "Split Pane Right", Action::SplitRight),
    ("split_down", "Split Pane Down", Action::SplitDown),
    (
        "focus_left",
        "Focus Pane Left",
        Action::FocusPane(Direction::Left),
    ),
    (
        "focus_right",
        "Focus Pane Right",
        Action::FocusPane(Direction::Right),
    ),
    (
        "focus_up",
        "Focus Pane Up",
        Action::FocusPane(Direction::Up),
    ),
    (
        "focus_down",
        "Focus Pane Down",
        Action::FocusPane(Direction::Down),
    ),
    (
        "resize_left",
        "Resize Pane Left",
        Action::ResizePane(Direction::Left),
    ),
    (
        "resize_right",
        "Resize Pane Right",
        Action::ResizePane(Direction::Right),
    ),
    (
        "resize_up",
        "Resize Pane Up",
        Action::ResizePane(Direction::Up),
    ),
    (
        "resize_down",
        "Resize Pane Down",
        Action::ResizePane(Direction::Down),
    ),
    (
        "swap_left",
        "Swap Pane Left",
        Action::SwapPane(Direction::Left),
    ),
    (
        "swap_right",
        "Swap Pane Right",
        Action::SwapPane(Direction::Right),
    ),
    ("swap_up", "Swap Pane Up", Action::SwapPane(Direction::Up)),
    (
        "swap_down",
        "Swap Pane Down",
        Action::SwapPane(Direction::Down),
    ),
    ("zoom_pane", "Zoom Pane (Toggle)", Action::ToggleZoomPane),
    ("equalize_panes", "Equalize Panes", Action::EqualizePanes),
    (
        "rotate_panes",
        "Rotate Split Direction",
        Action::RotatePanes,
    ),
    (
        "broadcast_input",
        "Broadcast Input to All Panes (Toggle)",
        Action::ToggleBroadcast,
    ),
    (
        "dim_inactive",
        "Dim Inactive Panes (Toggle)",
        Action::ToggleDimInactive,
    ),
    ("copy", "Copy", Action::Copy),
    ("paste", "Paste", Action::Paste),
    ("select_all", "Select All", Action::SelectAll),
    ("find", "Find", Action::Find),
    ("find_next", "Find Next", Action::FindNext),
    ("find_previous", "Find Previous", Action::FindPrevious),
    ("rename_pane", "Rename Pane", Action::RenamePane),
    ("zoom_in", "Increase Font Size", Action::ZoomIn),
    ("zoom_out", "Decrease Font Size", Action::ZoomOut),
    ("zoom_reset", "Reset Font Size", Action::ResetZoom),
    ("scroll_page_up", "Scroll Page Up", Action::ScrollPageUp),
    (
        "scroll_page_down",
        "Scroll Page Down",
        Action::ScrollPageDown,
    ),
    ("scroll_top", "Scroll to Top", Action::ScrollToTop),
    ("scroll_bottom", "Scroll to Bottom", Action::ScrollToBottom),
    (
        "clear_scrollback",
        "Clear Scrollback",
        Action::ClearScrollback,
    ),
    ("prev_prompt", "Jump to Previous Prompt", Action::PrevPrompt),
    ("next_prompt", "Jump to Next Prompt", Action::NextPrompt),
    (
        "select_last_output",
        "Select Last Command Output",
        Action::SelectLastOutput,
    ),
    (
        "copy_last_output",
        "Copy Last Command Output",
        Action::CopyLastOutput,
    ),
    ("command_palette", "Command Palette", Action::CommandPalette),
    (
        "history_picker",
        "Search Command History",
        Action::HistoryPicker,
    ),
    ("quick_select", "Quick Select (Hints)", Action::QuickSelect),
    ("opacity_up", "Increase Opacity", Action::OpacityUp),
    ("opacity_down", "Decrease Opacity", Action::OpacityDown),
    ("fullscreen", "Toggle Full Screen", Action::ToggleFullscreen),
    (
        "always_on_top",
        "Keep Window on Top (Toggle)",
        Action::ToggleAlwaysOnTop,
    ),
    (
        "export_scrollback",
        "Save Scrollback to File",
        Action::ExportScrollback,
    ),
    (
        "open_scrollback",
        "Open Scrollback in Editor",
        Action::OpenScrollback,
    ),
    (
        "copy_on_select",
        "Copy on Select (Toggle)",
        Action::ToggleCopyOnSelect,
    ),
    (
        "notifications",
        "Desktop Notifications (Toggle)",
        Action::ToggleNotifications,
    ),
    ("line_start", "Move to Line Start", Action::LineStart),
    ("line_end", "Move to Line End", Action::LineEnd),
    ("clear_line", "Clear Line", Action::ClearLine),
    ("kill_to_end", "Kill to End of Line", Action::KillToEnd),
];

impl Action {
    pub fn title(&self) -> String {
        match self {
            Action::SelectTab(n) => format!("Go to Tab {n}"),
            Action::SendText(text) => format!("Send {}", describe_text(text)),
            Action::CopyText(_) => "Copy Text".to_string(),
            Action::OpenLink(_) => "Open Link".to_string(),
            Action::OpenPath { .. } => "Open File".to_string(),
            Action::InsertCommand(_) => "Insert Command".to_string(),
            other => CATALOG
                .iter()
                .find(|(_, _, action)| action == other)
                .map_or_else(
                    || format!("{other:?}"),
                    |(_, title, _)| (*title).to_string(),
                ),
        }
    }

    /// Parse a config value: a catalog name, `tab:N`, or `text:<escaped>`
    /// where `\n`, `\r`, `\t`, `\e`, `\\` and `\xNN` are understood.
    pub fn parse(value: &str) -> Option<Action> {
        let value = value.trim();
        if let Some(rest) = value.strip_prefix("tab:") {
            return rest
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=9).contains(n))
                .map(Action::SelectTab);
        }
        if let Some(rest) = value.strip_prefix("text:") {
            let text = unescape(rest)?;
            return (!text.is_empty()).then_some(Action::SendText(text));
        }
        CATALOG
            .iter()
            .find(|(name, _, _)| name.eq_ignore_ascii_case(value))
            .map(|(_, _, action)| action.clone())
    }
}

fn describe_text(text: &str) -> String {
    let shown: String = text
        .chars()
        .take(24)
        .map(|c| if c.is_control() { '·' } else { c })
        .collect();
    format!("\"{shown}\"")
}

fn unescape(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'e' => out.push('\x1b'),
            '\\' => out.push('\\'),
            'x' => {
                let hi = chars.next()?.to_digit(16)?;
                let lo = chars.next()?.to_digit(16)?;
                let byte = hi * 16 + lo;
                if byte >= 0x80 {
                    return None;
                }
                out.push(char::from(byte as u8));
            }
            _ => return None,
        }
    }
    Some(out)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// A key plus modifiers. `key` is lower-case: a character, or a named key
/// such as `arrowup`, `enter`, `pageup`, `f5`, `space`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key: String,
    pub mods: Mods,
}

impl Chord {
    pub fn new(key: &str, mods: Mods) -> Self {
        Self {
            key: normalize_key(key),
            mods,
        }
    }

    /// Parse `cmd+shift+p`, `ctrl+cmd+f`, `cmd+opt+left`, `cmd+=`.
    pub fn parse(text: &str) -> Option<Chord> {
        let mut mods = Mods::default();
        let mut key: Option<String> = None;
        let parts: Vec<&str> = split_chord(text);
        for part in &parts {
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "cmd" | "command" | "super" | "meta" => mods.cmd = true,
                "shift" => mods.shift = true,
                "alt" | "opt" | "option" => mods.alt = true,
                "ctrl" | "control" => mods.ctrl = true,
                _ => {
                    if key.is_some() || part.is_empty() {
                        return None;
                    }
                    key = Some(normalize_key(part));
                }
            }
        }
        key.map(|key| Chord { key, mods })
    }

    /// Why this chord could never work as a shortcut, if it can't.
    fn problem(&self) -> Option<&'static str> {
        let printable = self.key.chars().count() == 1 || self.key == "space";
        if printable && !(self.mods.cmd || self.mods.ctrl || self.mods.alt) {
            return Some("needs cmd, ctrl or opt, or it could not be typed");
        }
        None
    }

    pub fn display(&self) -> String {
        let mut out = String::new();
        if self.mods.ctrl {
            out.push('⌃');
        }
        if self.mods.alt {
            out.push('⌥');
        }
        if self.mods.shift {
            out.push('⇧');
        }
        if self.mods.cmd {
            out.push('⌘');
        }
        out.push_str(&match self.key.as_str() {
            "arrowleft" => "←".to_string(),
            "arrowright" => "→".to_string(),
            "arrowup" => "↑".to_string(),
            "arrowdown" => "↓".to_string(),
            "enter" => "↩".to_string(),
            "backspace" => "⌫".to_string(),
            "delete" => "⌦".to_string(),
            "escape" => "⎋".to_string(),
            "tab" => "⇥".to_string(),
            "space" => "Space".to_string(),
            "pageup" => "PgUp".to_string(),
            "pagedown" => "PgDn".to_string(),
            "home" => "Home".to_string(),
            "end" => "End".to_string(),
            other if other.chars().count() == 1 => other.to_uppercase(),
            other => {
                let mut chars = other.chars();
                chars
                    .next()
                    .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            }
        });
        out
    }
}

/// Split on `+` but keep a literal `+` key (`cmd++`).
fn split_chord(text: &str) -> Vec<&str> {
    let text = text.trim();
    if let Some(prefix) = text.strip_suffix("++") {
        let mut parts: Vec<&str> = if prefix.is_empty() {
            Vec::new()
        } else {
            prefix.split('+').collect()
        };
        parts.push("+");
        return parts;
    }
    if text == "+" {
        return vec!["+"];
    }
    text.split('+').collect()
}

fn normalize_key(key: &str) -> String {
    let lower = key.to_lowercase();
    match lower.as_str() {
        "left" => "arrowleft".to_string(),
        "right" => "arrowright".to_string(),
        "up" => "arrowup".to_string(),
        "down" => "arrowdown".to_string(),
        "return" => "enter".to_string(),
        "esc" => "escape".to_string(),
        "pgup" => "pageup".to_string(),
        "pgdn" | "pgdown" => "pagedown".to_string(),
        " " => "space".to_string(),
        _ => lower,
    }
}

#[derive(Clone, Debug)]
pub struct Keymap {
    bindings: HashMap<Chord, Action>,
}

fn bind(map: &mut HashMap<Chord, Action>, chord: &str, action: Action) {
    let parsed = Chord::parse(chord).expect("built-in chord parses");
    map.insert(parsed, action);
}

impl Default for Keymap {
    fn default() -> Self {
        use Direction::{Down, Left, Right, Up};
        let mut m = HashMap::new();
        bind(&mut m, "cmd+t", Action::NewTab);
        bind(&mut m, "cmd+shift+t", Action::ReopenTab);
        bind(&mut m, "cmd+w", Action::ClosePane);
        bind(&mut m, "cmd+[", Action::PrevTab);
        bind(&mut m, "cmd+]", Action::NextTab);
        for n in 1..=9u8 {
            bind(&mut m, &format!("cmd+{n}"), Action::SelectTab(n));
        }
        bind(&mut m, "cmd+d", Action::SplitRight);
        bind(&mut m, "cmd+shift+d", Action::SplitDown);
        for (name, dir) in [("left", Left), ("right", Right), ("up", Up), ("down", Down)] {
            bind(&mut m, &format!("cmd+opt+{name}"), Action::FocusPane(dir));
            bind(&mut m, &format!("cmd+ctrl+{name}"), Action::ResizePane(dir));
            bind(
                &mut m,
                &format!("cmd+opt+shift+{name}"),
                Action::SwapPane(dir),
            );
        }
        bind(&mut m, "cmd+shift+enter", Action::ToggleZoomPane);
        bind(&mut m, "cmd+ctrl+=", Action::EqualizePanes);
        bind(&mut m, "cmd+opt+r", Action::RotatePanes);
        bind(&mut m, "cmd+opt+i", Action::ToggleBroadcast);
        bind(&mut m, "cmd+c", Action::Copy);
        bind(&mut m, "cmd+v", Action::Paste);
        bind(&mut m, "cmd+f", Action::Find);
        bind(&mut m, "cmd+g", Action::FindNext);
        bind(&mut m, "cmd+shift+g", Action::FindPrevious);
        bind(&mut m, "cmd+shift+r", Action::RenamePane);
        bind(&mut m, "cmd+=", Action::ZoomIn);
        bind(&mut m, "cmd++", Action::ZoomIn);
        bind(&mut m, "cmd+shift+=", Action::ZoomIn);
        bind(&mut m, "cmd+shift++", Action::ZoomIn);
        bind(&mut m, "cmd+-", Action::ZoomOut);
        bind(&mut m, "cmd+0", Action::ResetZoom);
        bind(&mut m, "cmd+arrowup", Action::ScrollPageUp);
        bind(&mut m, "cmd+arrowdown", Action::ScrollPageDown);
        bind(&mut m, "cmd+home", Action::ScrollToTop);
        bind(&mut m, "cmd+end", Action::ScrollToBottom);
        bind(&mut m, "cmd+shift+l", Action::ScrollToBottom);
        bind(&mut m, "cmd+opt+k", Action::ClearScrollback);
        bind(&mut m, "cmd+shift+arrowup", Action::PrevPrompt);
        bind(&mut m, "cmd+shift+arrowdown", Action::NextPrompt);
        bind(&mut m, "cmd+shift+a", Action::SelectLastOutput);
        bind(&mut m, "cmd+shift+c", Action::CopyLastOutput);
        bind(&mut m, "cmd+shift+p", Action::CommandPalette);
        bind(&mut m, "cmd+shift+h", Action::HistoryPicker);
        bind(&mut m, "cmd+shift+e", Action::QuickSelect);
        bind(&mut m, "cmd+ctrl+f", Action::ToggleFullscreen);
        bind(&mut m, "cmd+arrowleft", Action::LineStart);
        bind(&mut m, "cmd+arrowright", Action::LineEnd);
        bind(&mut m, "cmd+a", Action::LineStart);
        bind(&mut m, "cmd+e", Action::LineEnd);
        bind(&mut m, "cmd+backspace", Action::ClearLine);
        bind(&mut m, "cmd+delete", Action::ClearLine);
        bind(&mut m, "cmd+k", Action::KillToEnd);
        Self { bindings: m }
    }
}

impl Keymap {
    /// Defaults plus user overrides. A value of `none` (or empty) unbinds the
    /// chord. Invalid entries are skipped and reported.
    pub fn with_overrides(overrides: &BTreeMap<String, String>) -> (Keymap, Vec<String>) {
        let mut keymap = Keymap::default();
        let mut problems = Vec::new();
        for (chord_text, value) in overrides {
            let Some(chord) = Chord::parse(chord_text) else {
                problems.push(format!("unknown key chord \"{chord_text}\""));
                continue;
            };
            if let Some(problem) = chord.problem() {
                problems.push(format!("\"{chord_text}\" {problem}"));
                continue;
            }
            let value = value.trim();
            if value.is_empty() || value.eq_ignore_ascii_case("none") {
                keymap.bindings.remove(&chord);
                continue;
            }
            match Action::parse(value) {
                Some(action) => {
                    keymap.bindings.insert(chord, action);
                }
                None => problems.push(format!("unknown action \"{value}\" for {chord_text}")),
            }
        }
        (keymap, problems)
    }

    pub fn lookup(&self, chord: &Chord) -> Option<&Action> {
        self.bindings.get(chord)
    }

    /// The shortest-looking chord bound to `action`, for palette hints.
    pub fn chord_for(&self, action: &Action) -> Option<Chord> {
        self.bindings
            .iter()
            .filter(|(_, bound)| *bound == action)
            .map(|(chord, _)| chord)
            .min_by_key(|chord| {
                (
                    [
                        chord.mods.cmd,
                        chord.mods.shift,
                        chord.mods.alt,
                        chord.mods.ctrl,
                    ]
                    .iter()
                    .filter(|m| **m)
                    .count(),
                    chord.display(),
                )
            })
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn chords_parse_with_aliases_and_any_order() {
        assert_eq!(chord("Shift+Cmd+P"), chord("cmd+shift+p"));
        assert_eq!(chord("cmd+opt+left"), chord("super+alt+arrowleft"));
        assert_eq!(chord("cmd++").key, "+");
        assert!(chord("cmd++").mods.cmd);
        assert_eq!(chord("+").key, "+");
        assert!(Chord::parse("cmd+").is_none());
        assert!(Chord::parse("cmd+a+b").is_none());
        assert!(Chord::parse("").is_none());
    }

    #[test]
    fn display_uses_mac_symbols() {
        assert_eq!(chord("cmd+shift+p").display(), "⇧⌘P");
        assert_eq!(chord("ctrl+opt+left").display(), "⌃⌥←");
        assert_eq!(chord("cmd+enter").display(), "⌘↩");
    }

    #[test]
    fn existing_bindings_are_preserved() {
        let keymap = Keymap::default();
        let get = |text: &str| keymap.lookup(&chord(text)).cloned();
        assert_eq!(get("cmd+left"), Some(Action::LineStart));
        assert_eq!(get("cmd+right"), Some(Action::LineEnd));
        assert_eq!(get("cmd+backspace"), Some(Action::ClearLine));
        assert_eq!(get("cmd+k"), Some(Action::KillToEnd));
        assert_eq!(get("cmd+a"), Some(Action::LineStart));
        assert_eq!(get("cmd+e"), Some(Action::LineEnd));
        assert_eq!(get("cmd+up"), Some(Action::ScrollPageUp));
        assert_eq!(get("cmd+d"), Some(Action::SplitRight));
        assert_eq!(get("cmd+shift+d"), Some(Action::SplitDown));
        assert_eq!(get("cmd+shift+l"), Some(Action::ScrollToBottom));
        assert_eq!(get("cmd+7"), Some(Action::SelectTab(7)));
        assert_eq!(get("cmd+="), Some(Action::ZoomIn));
        assert_eq!(get("cmd++"), Some(Action::ZoomIn));
        assert_eq!(get("cmd+shift+="), Some(Action::ZoomIn));
        assert_eq!(
            get("cmd+opt+left"),
            Some(Action::FocusPane(Direction::Left))
        );
    }

    #[test]
    fn default_bindings_do_not_shadow_each_other_by_accident() {
        let keymap = Keymap::default();
        let mut seen: HashMap<&Chord, &Action> = HashMap::new();
        for (chord, action) in &keymap.bindings {
            assert!(seen.insert(chord, action).is_none());
        }
        assert!(keymap.bindings.len() > 50);
    }

    #[test]
    fn overrides_rebind_unbind_and_report_problems() {
        let mut overrides = BTreeMap::new();
        overrides.insert("cmd+k".to_string(), "clear_scrollback".to_string());
        overrides.insert("cmd+e".to_string(), "none".to_string());
        overrides.insert("ctrl+shift+x".to_string(), r"text:exit\r".to_string());
        overrides.insert("cmd+shift+y".to_string(), "no_such_action".to_string());
        overrides.insert("cmd+".to_string(), "copy".to_string());
        let (keymap, problems) = Keymap::with_overrides(&overrides);
        assert_eq!(
            keymap.lookup(&chord("cmd+k")),
            Some(&Action::ClearScrollback)
        );
        assert_eq!(keymap.lookup(&chord("cmd+e")), None);
        assert_eq!(
            keymap.lookup(&chord("ctrl+shift+x")),
            Some(&Action::SendText("exit\r".into()))
        );
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn named_keys_bind_without_modifiers_but_typing_keys_do_not() {
        let overrides = ["f5", "shift+pageup", "x", "shift+x", "space", "opt+x"]
            .map(|chord| (chord.to_string(), "find".to_string()))
            .into();
        let (keymap, problems) = Keymap::with_overrides(&overrides);
        for bound in ["f5", "shift+pageup", "opt+x"] {
            assert_eq!(keymap.lookup(&chord(bound)), Some(&Action::Find), "{bound}");
        }
        for ignored in ["x", "shift+x", "space"] {
            assert_eq!(keymap.lookup(&chord(ignored)), None, "{ignored}");
        }
        assert_eq!(problems.len(), 3, "{problems:?}");
    }

    #[test]
    fn action_names_round_trip_through_the_catalog() {
        for (name, _, action) in CATALOG {
            assert_eq!(Action::parse(name).as_ref(), Some(action), "{name}");
            assert!(!action.title().is_empty());
        }
        let mut names: Vec<&str> = CATALOG.iter().map(|(name, _, _)| *name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "catalog names are unique");
    }

    #[test]
    fn send_text_escapes_are_strict() {
        assert_eq!(
            Action::parse(r"text:a\tb\x03\e"),
            Some(Action::SendText("a\tb\x03\x1b".into()))
        );
        assert_eq!(Action::parse(r"text:bad\q"), None);
        assert_eq!(Action::parse(r"text:\xff"), None);
        assert_eq!(Action::parse("text:"), None);
        assert_eq!(Action::parse("tab:3"), Some(Action::SelectTab(3)));
        assert_eq!(Action::parse("tab:0"), None);
        assert_eq!(Action::parse("tab:10"), None);
    }

    #[test]
    fn palette_hints_prefer_the_simplest_chord() {
        let keymap = Keymap::default();
        assert_eq!(
            keymap.chord_for(&Action::LineStart).unwrap().display(),
            "⌘A"
        );
        assert_eq!(
            keymap.chord_for(&Action::CommandPalette).unwrap().display(),
            "⇧⌘P"
        );
        assert!(keymap.chord_for(&Action::OpacityUp).is_none());
    }
}
