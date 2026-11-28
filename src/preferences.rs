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
    pub fn load() -> Self {
        Self::path()
            .map(|path| Self::load_from(&path))
            .unwrap_or_default()
    }
    pub fn load_from(path: &Path) -> Self {
        let mut preferences: Self = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        preferences.font_size = if preferences.font_size.is_finite() {
            preferences.font_size.clamp(8., 48.)
        } else {
            FONT_SIZE_PT
        };
        preferences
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
        let loaded = Preferences::load_from(&path);
        assert_eq!(loaded.font_size, 20.);
        assert_eq!(loaded.background(), prefs.background());
        std::fs::write(&path, r#"{"font_size":1000}"#).unwrap();
        assert_eq!(Preferences::load_from(&path).font_size, 48.);
        std::fs::write(&path, "bad json").unwrap();
        assert_eq!(Preferences::load_from(&path).font_size, FONT_SIZE_PT);
    }
}
