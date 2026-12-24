use crate::config::{BackgroundAppearance, Color, DEFAULT_BACKGROUND_APPEARANCE, FONT_SIZE_PT};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub font_size: f32,
    pub background_rgb: [u8; 3],
    pub background_alpha: u8,
    pub use_tmux: bool,
    pub clipboard_read_policy: crate::clipboard::ReadPolicy,
    /// Copy the selection to the clipboard as soon as the mouse is released.
    pub copy_on_select: bool,
    /// Desktop notifications for finished long commands and OSC 9/777 requests
    /// while the window is not focused.
    pub notifications: bool,
    /// Commands running at least this long notify when they finish unfocused.
    pub notify_after_secs: u64,
    /// Let programs set the system clipboard with OSC 52.
    pub clipboard_write: bool,
    /// Ask before pasting several lines into a program without bracketed paste.
    pub confirm_multiline_paste: bool,
    /// Draw prompt/exit-status marks in the gutter (needs shell integration).
    pub prompt_marks: bool,
    /// Dim panes that do not have keyboard focus.
    pub dim_inactive: bool,
    /// Flash the window on BEL and bounce the Dock icon when unfocused.
    pub visual_bell: bool,
    /// Editor command for Cmd+click on `path:line:col`. `{path}`, `{line}`
    /// and `{col}` are replaced; empty uses the system default for the file.
    pub editor_command: String,
    /// Extra key bindings: chord (`cmd+shift+p`) → action name, `none`,
    /// `tab:N` or `text:<escaped>`.
    pub keybindings: std::collections::BTreeMap<String, String>,
}

impl Default for Preferences {
    fn default() -> Self {
        let bg = DEFAULT_BACKGROUND_APPEARANCE;
        Self {
            font_size: FONT_SIZE_PT,
            background_rgb: [bg.color.r, bg.color.g, bg.color.b],
            background_alpha: bg.alpha,
            use_tmux: false,
            clipboard_read_policy: crate::clipboard::ReadPolicy::default(),
            copy_on_select: false,
            notifications: true,
            notify_after_secs: 10,
            clipboard_write: true,
            confirm_multiline_paste: true,
            prompt_marks: true,
            dim_inactive: true,
            visual_bell: true,
            editor_command: String::new(),
            keybindings: std::collections::BTreeMap::new(),
        }
    }
}

impl Preferences {
    pub fn path() -> Option<PathBuf> {
        Some(
            PathBuf::from(std::env::var_os("HOME")?)
                .join("Library/Application Support/term/preferences.json"),
        )
    }
    /// Loads the saved preferences plus messages about anything ignored.
    pub fn load() -> (Self, Vec<String>) {
        Self::path()
            .map(|path| Self::load_from(&path))
            .unwrap_or_default()
    }
    pub fn load_from(path: &Path) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut preferences = match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(serde_json::Value::Object(fields)) => Self::from_fields(fields, &mut problems),
                Ok(_) => {
                    problems.push("preferences.json must be a JSON object".into());
                    Self::default()
                }
                Err(error) => {
                    problems.push(format!("preferences.json is not valid JSON: {error}"));
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        };
        if !problems.is_empty() {
            // Keep a hand-edited file recoverable: the next save replaces it.
            let _ = std::fs::copy(path, path.with_extension("json.bad"));
        }
        preferences.font_size = if preferences.font_size.is_finite() {
            preferences.font_size.clamp(8., 48.)
        } else {
            FONT_SIZE_PT
        };
        preferences.notify_after_secs = preferences.notify_after_secs.clamp(1, 86_400);
        (preferences, problems)
    }
    /// Applies each field on its own so one bad value cannot discard the rest.
    fn from_fields(
        fields: serde_json::Map<String, serde_json::Value>,
        problems: &mut Vec<String>,
    ) -> Self {
        let mut accepted = serde_json::Map::new();
        for (name, value) in fields {
            let single = serde_json::Map::from_iter([(name.clone(), value.clone())]);
            match serde_json::from_value::<Self>(single.into()) {
                Ok(_) => {
                    accepted.insert(name, value);
                }
                Err(error) => problems.push(format!("Ignored preference {name}: {error}")),
            }
        }
        serde_json::from_value(accepted.into()).unwrap_or_default()
    }
    pub fn background(&self) -> BackgroundAppearance {
        BackgroundAppearance::new(
            Color::new(
                self.background_rgb[0],
                self.background_rgb[1],
                self.background_rgb[2],
            ),
            self.background_alpha,
        )
    }
    pub fn set_background(&mut self, bg: BackgroundAppearance) {
        self.background_rgb = [bg.color.r, bg.color.g, bg.color.b];
        self.background_alpha = bg.alpha;
    }
    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(
            &Self::path().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "HOME is unset")
            })?,
        )
    }
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preferences_round_trip_and_old_files_get_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        let mut prefs = Preferences {
            font_size: 20.,
            ..Default::default()
        };
        prefs.set_background(BackgroundAppearance::new(Color::new(1, 2, 3), 120));
        prefs.save_to(&path).unwrap();
        let (loaded, problems) = Preferences::load_from(&path);
        assert!(problems.is_empty());
        assert_eq!(loaded.font_size, 20.);
        assert_eq!(loaded.background(), prefs.background());
        std::fs::write(&path, r#"{"font_size":1000}"#).unwrap();
        assert_eq!(Preferences::load_from(&path).0.font_size, 48.);
        std::fs::write(&path, "bad json").unwrap();
        let (loaded, problems) = Preferences::load_from(&path);
        assert_eq!(loaded.font_size, FONT_SIZE_PT);
        assert_eq!(problems.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("prefs.json.bad")).unwrap(),
            "bad json"
        );
    }

    #[test]
    fn new_options_default_sensibly_and_load_from_partial_files() {
        let defaults = Preferences::default();
        assert!(defaults.notifications && defaults.prompt_marks && defaults.dim_inactive);
        assert!(!defaults.copy_on_select);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        std::fs::write(
            &path,
            r#"{"copy_on_select":true,"notify_after_secs":0,
                "keybindings":{"cmd+shift+x":"text:ls\r"}}"#,
        )
        .unwrap();
        let loaded = Preferences::load_from(&path).0;
        assert!(loaded.copy_on_select);
        assert_eq!(loaded.notify_after_secs, 1);
        assert_eq!(loaded.keybindings["cmd+shift+x"], "text:ls\r");
        assert!(loaded.confirm_multiline_paste);
    }

    #[test]
    fn one_bad_value_does_not_discard_the_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        let text = r#"{"font_size":20,"notify_after_secs":"soon","copy_on_select":true}"#;
        std::fs::write(&path, text).unwrap();
        let (loaded, problems) = Preferences::load_from(&path);
        assert_eq!(loaded.font_size, 20.);
        assert!(loaded.copy_on_select);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("notify_after_secs"));
        let backup = std::fs::read_to_string(dir.path().join("prefs.json.bad"));
        assert_eq!(backup.unwrap(), text);
    }
}
