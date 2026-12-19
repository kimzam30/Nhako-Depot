//! User preferences stored in `${XDG_CONFIG_HOME:-~/.config}/depot/settings.json`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How the app catalog is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    List,
    #[default]
    Medium,
    Large,
}

/// Persistent user settings for Depot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub view_mode: ViewMode,
    pub auto_check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { view_mode: ViewMode::Medium, auto_check_updates: true }
    }
}

impl Settings {
    /// Path to `settings.json` under the user's config directory.
    pub fn path() -> PathBuf {
        let base = depot_core::xdg_dir("XDG_CONFIG_HOME").unwrap_or_else(|| crate::system::home().join(".config"));
        base.join("depot").join("settings.json")
    }

    /// Load settings from disk, falling back to defaults if missing or invalid.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    /// Load settings from a specific path, falling back to defaults if missing or invalid.
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Save settings to disk atomically, ignoring I/O errors so preferences never crash the UI.
    pub fn save(&self) {
        self.save_to(&Self::path());
    }

    /// Save settings atomically to a specific path.
    pub fn save_to(&self, path: &Path) {
        let Some(dir) = path.parent() else { return };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let Ok(json) = serde_json::to_string_pretty(self) else {
            return;
        };
        let tmp = dir.join(format!(".settings-{}.tmp", std::process::id()));
        if std::fs::write(&tmp, format!("{json}\n")).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("depot-settings-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("depot").join("settings.json")
    }

    #[test]
    fn missing_file_returns_defaults() {
        let p = temp_path("missing");
        assert_eq!(Settings::load_from(&p), Settings::default());
    }

    #[test]
    fn invalid_json_falls_back_to_defaults() {
        let p = temp_path("invalid");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{not valid json").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn round_trip_saves_and_loads() {
        let p = temp_path("roundtrip");
        let s = Settings { view_mode: ViewMode::Large, auto_check_updates: false };
        s.save_to(&p);
        assert_eq!(Settings::load_from(&p), s);
        let _ = std::fs::remove_dir_all(p.parent().unwrap().parent().unwrap());
    }
}
