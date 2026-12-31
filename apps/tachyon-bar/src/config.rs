use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BarConfig {
    #[serde(default = "default_auto_collapse")]
    pub auto_collapse_secs: Option<u64>,
    /// When enabled, apps newly added to macOS Control Center's menu bar list are hidden automatically.
    #[serde(default)]
    pub auto_hide_new_apps: bool,
    /// Known app keys (`bundle:<id>` or `adhoc:<path>`) already seen by FeatherBar so existing
    /// visible apps and manually restored apps stay visible even when `auto_hide_new_apps` is enabled.
    #[serde(default)]
    pub known_apps: HashSet<String>,
    /// Journal of bundle IDs hidden by FeatherBar (for display in the floating bar & clean restore).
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
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("FeatherBar"),
        )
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
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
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
