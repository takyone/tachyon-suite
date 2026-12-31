use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;

use tachyon_core::fs_safe::{read_regular_file_capped, write_private_file_atomic};
use tachyon_core::paths::{ensure_app_support_migrated, TachyonApp};

const MAX_CONFIG_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BarConfig {
    #[serde(default = "default_auto_collapse")]
    pub auto_collapse_secs: Option<u64>,
    /// When enabled, apps newly added to macOS Control Center's menu bar list are hidden automatically.
    #[serde(default)]
    pub auto_hide_new_apps: bool,
    /// Known app keys (`bundle:<id>` or `adhoc:<path>`) already seen by TachyonBar so existing
    /// visible apps and manually restored apps stay visible even when `auto_hide_new_apps` is enabled.
    #[serde(default)]
    pub known_apps: HashSet<String>,
    /// Journal of bundle IDs hidden by TachyonBar (for display in the floating bar & clean restore).
    #[serde(default)]
    pub hidden_bundles: HashSet<String>,
}

fn default_auto_collapse() -> Option<u64> {
    Some(10)
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            auto_collapse_secs: Some(10),
            auto_hide_new_apps: false,
            known_apps: HashSet::new(),
            hidden_bundles: HashSet::new(),
        }
    }
}

impl BarConfig {
    pub fn app_support_dir() -> Option<PathBuf> {
        Some(ensure_app_support_migrated(TachyonApp::Bar))
    }

    pub fn config_path() -> Option<PathBuf> {
        Some(Self::app_support_dir()?.join("config.json"))
    }

    pub fn bookmark_path() -> Option<PathBuf> {
        Some(Self::app_support_dir()?.join("controlcenter.bookmark"))
    }

    pub fn backup_plist_path() -> Option<PathBuf> {
        Some(Self::app_support_dir()?.join("group.com.apple.controlcenter.backup.plist"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(bytes) = read_regular_file_capped(&path, MAX_CONFIG_BYTES) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = write_private_file_atomic(&path, json.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_roundtrip() {
        let mut cfg = BarConfig::default();
        assert_eq!(cfg.auto_collapse_secs, Some(10));
        assert!(!cfg.auto_hide_new_apps);
        assert!(cfg.known_apps.is_empty());
        cfg.auto_hide_new_apps = true;
        cfg.known_apps.insert("bundle:com.example.demo".to_string());
        cfg.hidden_bundles.insert("com.example.demo".to_string());
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: BarConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn legacy_config_deserializes_with_auto_hide_defaults() {
        let legacy = r#"{"auto_collapse_secs": 10, "hidden_bundles": ["com.example.a"]}"#;
        let parsed: BarConfig = serde_json::from_str(legacy).unwrap();
        assert!(!parsed.auto_hide_new_apps);
        assert!(parsed.known_apps.is_empty());
        assert!(parsed.hidden_bundles.contains("com.example.a"));
    }
}
