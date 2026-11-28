use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::vault::atomic_write;

pub const DEFAULT_AUTO_LOCK_MINUTES: u64 = 5;
pub const DEFAULT_HIDE_GRACE_MINUTES: u64 = 1;
pub const DEFAULT_GLOBAL_SHORTCUT: &str = "Ctrl+Shift+Q";
pub const MIN_AUTO_LOCK_MINUTES: u64 = 1;
pub const MAX_TIMEOUT_MINUTES: u64 = 120;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DesktopPreferences {
    pub always_on_top: bool,
    pub auto_lock_minutes: u64,
    pub hide_grace_minutes: u64,
    pub global_toggle_shortcut: String,
    pub launch_at_startup: bool,
}

impl Default for DesktopPreferences {
    fn default() -> Self {
        Self {
            always_on_top: false,
            auto_lock_minutes: DEFAULT_AUTO_LOCK_MINUTES,
            hide_grace_minutes: DEFAULT_HIDE_GRACE_MINUTES,
            global_toggle_shortcut: DEFAULT_GLOBAL_SHORTCUT.to_string(),
            launch_at_startup: false,
        }
    }
}

impl DesktopPreferences {
    pub fn sanitized(mut self) -> Self {
        self.auto_lock_minutes = self
            .auto_lock_minutes
            .clamp(MIN_AUTO_LOCK_MINUTES, MAX_TIMEOUT_MINUTES);
        self.hide_grace_minutes = self.hide_grace_minutes.min(self.auto_lock_minutes);
        let trimmed = self.global_toggle_shortcut.trim();
        self.global_toggle_shortcut = if trimmed.is_empty() {
            DEFAULT_GLOBAL_SHORTCUT.to_string()
        } else {
            trimmed.to_string()
        };
        self
    }
}

pub fn load(path: &Path) -> Result<DesktopPreferences> {
    if !path.exists() {
        return Ok(DesktopPreferences::default());
    }

    let bytes = fs::read(path)
        .with_context(|| format!("failed to read desktop preferences at {}", path.display()))?;
    let prefs = serde_json::from_slice::<DesktopPreferences>(&bytes)
        .with_context(|| format!("failed to parse desktop preferences at {}", path.display()))?;
    Ok(prefs.sanitized())
}

pub fn save(path: &Path, preferences: &DesktopPreferences) -> Result<()> {
    let sanitized = preferences.clone().sanitized();
    let data = serde_json::to_vec_pretty(&sanitized).context("failed to serialize preferences")?;
    atomic_write(path, &data, "desktop preferences")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::{DEFAULT_GLOBAL_SHORTCUT, DesktopPreferences, load, save};

    #[test]
    fn load_defaults_when_file_missing() {
        let dir = tempdir().expect("temp dir should be created");
        let path = dir.path().join("prefs.json");

        let prefs = load(&path).expect("load should succeed");
        assert_eq!(prefs, DesktopPreferences::default());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempdir().expect("temp dir should be created");
        let path = dir.path().join("prefs.json");

        let prefs = DesktopPreferences {
            always_on_top: true,
            auto_lock_minutes: 15,
            hide_grace_minutes: 2,
            global_toggle_shortcut: "Ctrl+Alt+V".to_string(),
            launch_at_startup: true,
        };

        save(&path, &prefs).expect("save should succeed");
        let loaded = load(&path).expect("load should succeed");
        assert_eq!(prefs, loaded);
    }

    #[test]
    fn load_sanitizes_out_of_range_values() {
        let dir = tempdir().expect("temp dir should be created");
        let path = dir.path().join("prefs.json");
        fs::write(
            &path,
            r#"{
  "auto_lock_minutes": 0,
  "hide_grace_minutes": 999,
  "global_toggle_shortcut": "   "
}"#,
        )
        .expect("prefs file should be written");

        let loaded = load(&path).expect("load should succeed");
        assert_eq!(loaded.auto_lock_minutes, 1);
        assert_eq!(loaded.hide_grace_minutes, 1);
        assert_eq!(loaded.global_toggle_shortcut, DEFAULT_GLOBAL_SHORTCUT);
    }
}
