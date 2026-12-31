use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

use tachyon_core::fs_safe::{read_regular_file_capped, write_private_file_atomic};
use tachyon_core::paths::{TachyonApp, ensure_app_support_migrated};
use tachyon_policy::{clamp_volume_scalar, effective_volume_gain};

pub const DEFAULT_VOLUME: f32 = 1.0;
pub const MAX_VOLUME: f32 = 1.5;

const MAX_CONFIG_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct AppVolumePref {
    pub volume: f32,
    pub muted: bool,
}

impl Default for AppVolumePref {
    fn default() -> Self {
        Self {
            volume: DEFAULT_VOLUME,
            muted: false,
        }
    }
}

impl AppVolumePref {
    pub fn clamped(volume: f32, muted: bool) -> Self {
        Self {
            volume: clamp_volume_scalar(volume as f64, MAX_VOLUME as f64) as f32,
            muted,
        }
    }

    /// Returns the effective scalar audio gain (`0.0` when muted or non-finite).
    #[allow(dead_code)]
    pub fn effective_gain(&self) -> f32 {
        let clamped = clamp_volume_scalar(self.volume as f64, MAX_VOLUME as f64);
        effective_volume_gain(clamped, self.muted) as f32
    }

    /// Returns true if this preference requires a Core Audio Process Tap.
    /// When false (100% and unmuted), zero audio processing overhead is needed.
    pub fn needs_tap(&self) -> bool {
        self.muted || (self.volume - DEFAULT_VOLUME).abs() >= 0.005
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MixerConfig {
    #[serde(default)]
    pub apps: HashMap<String, AppVolumePref>,
}

impl MixerConfig {
    pub fn config_path() -> PathBuf {
        ensure_app_support_migrated(TachyonApp::Mixer).join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(raw) = read_regular_file_capped(&path, MAX_CONFIG_BYTES) else {
            return Self::default();
        };
        let mut cfg: Self = serde_json::from_slice(&raw).unwrap_or_default();
        for pref in cfg.apps.values_mut() {
            *pref = AppVolumePref::clamped(pref.volume, pref.muted);
        }
        cfg.apps.retain(|_, pref| pref.needs_tap());
        cfg
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = write_private_file_atomic(&path, json.as_bytes());
        }
    }

    pub fn get(&self, app_key: &str) -> AppVolumePref {
        self.apps.get(app_key).copied().unwrap_or_default()
    }

    pub fn set(&mut self, app_key: &str, pref: AppVolumePref) {
        if pref.needs_tap() {
            self.apps.insert(app_key.to_string(), pref);
        } else {
            self.apps.remove(app_key);
        }
    }

    pub fn reset_all(&mut self) {
        self.apps.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_tap_only_when_modified() {
        assert!(!AppVolumePref::default().needs_tap());
        assert!(!AppVolumePref::clamped(1.002, false).needs_tap());
        assert!(AppVolumePref::clamped(0.5, false).needs_tap());
        assert!(AppVolumePref::clamped(1.25, false).needs_tap());
        assert!(AppVolumePref::clamped(1.0, true).needs_tap());
    }

    #[test]
    fn config_removes_default_entries() {
        let mut cfg = MixerConfig::default();
        cfg.set("com.apple.Safari", AppVolumePref::clamped(0.4, false));
        assert!(cfg.apps.contains_key("com.apple.Safari"));

        cfg.set("com.apple.Safari", AppVolumePref::clamped(1.0, false));
        assert!(!cfg.apps.contains_key("com.apple.Safari"));
    }
}
