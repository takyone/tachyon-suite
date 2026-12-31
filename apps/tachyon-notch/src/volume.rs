use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{ClassType, MainThreadMarker, msg_send};
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::CGRect;
use objc2_foundation::{
    NSDistributedNotificationCenter, NSMutableDictionary, NSNotification, NSNumber, NSObject,
    NSString,
};
use serde::Deserialize;
use tachyon_core::fs_safe::read_regular_file_capped;
use tachyon_core::ipc_contract::{LEGACY_MIXER_SET_VOLUME_NOTIF, MIXER_SET_VOLUME_NOTIF};
use tachyon_core::paths::{TachyonApp, home_dir, mixer_config_path};
use tachyon_policy::{clamp_volume_scalar, effective_volume_gain};
use tachyon_ui::TachyonVolumeSlider;

pub const MAX_VOLUME: f64 = 1.5;

const LEGACY_MIXER_BUNDLE_ID: &str = "com.takyone.feather-mixer";

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
pub struct VolumePref {
    pub volume: f32,
    pub muted: bool,
}

impl Default for VolumePref {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl VolumePref {
    pub fn clamped(volume: f32, muted: bool) -> Self {
        Self {
            volume: clamp_volume_scalar(volume as f64, MAX_VOLUME) as f32,
            muted,
        }
    }

    pub fn effective_gain(&self) -> f64 {
        effective_volume_gain(self.volume as f64, self.muted)
    }

    pub fn needs_tap(&self) -> bool {
        self.muted || (self.volume - 1.0).abs() >= 0.005
    }
}

#[derive(Debug, Default, Deserialize)]
struct SharedMixerConfig {
    #[serde(default)]
    apps: HashMap<String, VolumePref>,
}

/// Shared per-app volume bridge synchronized with TachyonMixer (and legacy FeatherMixer)
/// via `config.json` + `NSDistributedNotificationCenter` so only the Mixer owns Core Audio
/// Process Taps (zero double-audio, zero extra audio permissions, instant two-way sync).
pub struct VolumeBridge {
    prefs: HashMap<String, VolumePref>,
    last_post_at: Option<Instant>,
    launched_mixer_at: Option<Instant>,
}

impl VolumeBridge {
    pub fn load() -> Self {
        let mut bridge = Self {
            prefs: HashMap::new(),
            last_post_at: None,
            launched_mixer_at: None,
        };
        bridge.reload_from_disk();
        bridge
    }

    fn legacy_config_path() -> PathBuf {
        home_dir()
            .join("Library")
            .join("Application Support")
            .join(TachyonApp::Mixer.legacy_display_name())
            .join("config.json")
    }

    fn resolve_config_path(canonical: PathBuf, legacy: PathBuf) -> Option<PathBuf> {
        if canonical.is_file() {
            Some(canonical)
        } else if legacy.is_file() {
            Some(legacy)
        } else {
            None
        }
    }

    pub fn reload_from_disk(&mut self) {
        let Some(path) = Self::resolve_config_path(mixer_config_path(), Self::legacy_config_path())
        else {
            return;
        };
        let Ok(raw) = read_regular_file_capped(&path, 512 * 1024) else {
            return;
        };
        if let Ok(cfg) = serde_json::from_slice::<SharedMixerConfig>(&raw) {
            self.prefs = cfg
                .apps
                .into_iter()
                .map(|(k, v)| (k, VolumePref::clamped(v.volume, v.muted)))
                .collect();
        }
    }

    pub fn get(&self, app_key: &str) -> VolumePref {
        self.prefs.get(app_key).copied().unwrap_or_default()
    }

    /// Apply a remote state update broadcasted by TachyonMixer or legacy FeatherMixer.
    pub fn apply_mixer_notification(&mut self, note: &NSNotification) -> bool {
        let Some(info) = note.userInfo() else {
            return false;
        };
        unsafe {
            let reset_k = NSString::from_str("resetAll");
            let reset_obj: Option<Retained<AnyObject>> =
                msg_send![&*info, objectForKey: &*reset_k];
            if let Some(v) = reset_obj {
                let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                if is_num {
                    let n: &NSNumber = &*(Retained::as_ptr(&v) as *const NSNumber);
                    if n.boolValue() {
                        self.prefs.clear();
                        return true;
                    }
                }
            }

            let key_k = NSString::from_str("key");
            let key_obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*key_k];
            let Some(k_val) = key_obj else { return false };
            let is_str: bool = msg_send![&*k_val, isKindOfClass: NSString::class()];
            if !is_str {
                return false;
            }
            let app_key = (&*(Retained::as_ptr(&k_val) as *const NSString)).to_string();

            let vol_k = NSString::from_str("volume");
            let vol = {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*vol_k];
                obj.and_then(|v| {
                    let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                    if is_num {
                        Some((&*(Retained::as_ptr(&v) as *const NSNumber)).floatValue())
                    } else {
                        None
                    }
                })
                .unwrap_or(1.0)
            };

            let mute_k = NSString::from_str("muted");
            let muted = {
                let obj: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: &*mute_k];
                obj.and_then(|v| {
                    let is_num: bool = msg_send![&*v, isKindOfClass: NSNumber::class()];
                    if is_num {
                        Some((&*(Retained::as_ptr(&v) as *const NSNumber)).boolValue())
                    } else {
                        None
                    }
                })
                .unwrap_or(false)
            };

            let pref = VolumePref::clamped(vol, muted);
            if pref.needs_tap() {
                self.prefs.insert(app_key, pref);
            } else {
                self.prefs.remove(&app_key);
            }
            true
        }
    }

    /// Update local volume state and push it to TachyonMixer (and legacy FeatherMixer) in real time.
    pub fn set_volume(&mut self, app_key: &str, pref: VolumePref, save: bool) {
        let pref = VolumePref::clamped(pref.volume, pref.muted);
        if pref.needs_tap() {
            self.prefs.insert(app_key.to_string(), pref);
        } else {
            self.prefs.remove(app_key);
        }

        // Throttle rapid drag IPC to ~40Hz; always send immediately on commit/mute/scroll.
        let now = Instant::now();
        if !save
            && let Some(prev) = self.last_post_at
            && now.duration_since(prev) < Duration::from_millis(25)
        {
            return;
        }
        self.last_post_at = Some(now);

        if pref.needs_tap() {
            self.ensure_mixer_running();
        }
        Self::post_set_volume(app_key, pref, save);
    }

    fn ensure_mixer_running(&mut self) {
        let now = Instant::now();
        if let Some(prev) = self.launched_mixer_at
            && now.duration_since(prev) < Duration::from_secs(5)
        {
            return;
        }
        let canonical_bid = TachyonApp::Mixer.bundle_id();
        let running = NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .any(|a| {
                a.bundleIdentifier().is_some_and(|b| {
                    let s = b.to_string();
                    s == canonical_bid || s == LEGACY_MIXER_BUNDLE_ID
                })
            });
        if running {
            return;
        }
        let canonical_app = PathBuf::from("/Applications/TachyonMixer.app");
        let legacy_app = PathBuf::from("/Applications/FeatherMixer.app");
        let target_app = if canonical_app.exists() {
            Some(canonical_app)
        } else if legacy_app.exists() {
            Some(legacy_app)
        } else {
            None
        };
        if let Some(app_path) = target_app {
            self.launched_mixer_at = Some(now);
            let _ = Command::new("/usr/bin/open")
                .arg("-g")
                .arg(app_path)
                .spawn();
        }
    }

    fn post_set_volume(app_key: &str, pref: VolumePref, save: bool) {
        let dict = NSMutableDictionary::<NSString, AnyObject>::new();
        unsafe {
            let k_key = NSString::from_str("key");
            let v_key = NSString::from_str(app_key);
            let _: () = msg_send![&dict, setObject: &*v_key, forKey: &*k_key];

            let k_vol = NSString::from_str("volume");
            let v_vol = NSNumber::new_f32(pref.volume);
            let _: () = msg_send![&dict, setObject: &*v_vol, forKey: &*k_vol];

            let k_mute = NSString::from_str("muted");
            let v_mute = NSNumber::new_bool(pref.muted);
            let _: () = msg_send![&dict, setObject: &*v_mute, forKey: &*k_mute];

            let k_save = NSString::from_str("save");
            let v_save = NSNumber::new_bool(save);
            let _: () = msg_send![&dict, setObject: &*v_save, forKey: &*k_save];

            let center = NSDistributedNotificationCenter::defaultCenter();
            let obj = NSString::from_str(TachyonApp::Notch.slug());
            for notif_name in [MIXER_SET_VOLUME_NOTIF, LEGACY_MIXER_SET_VOLUME_NOTIF] {
                let name = NSString::from_str(notif_name);
                let _: () = msg_send![
                    &center,
                    postNotificationName: &*name,
                    object: &*obj,
                    userInfo: &*dict,
                    deliverImmediately: Bool::YES
                ];
            }
        }
    }
}

/// Builds a shared `tachyon_ui::TachyonVolumeSlider` configured for TachyonNotch's
/// `0.0..=1.5` per-app volume range and bound to `app_key`.
pub fn make_notch_volume_slider(
    mtm: MainThreadMarker,
    frame: CGRect,
    app_key: &str,
    pref: VolumePref,
    target: &NSObject,
    action: Sel,
) -> Retained<TachyonVolumeSlider> {
    let slider = TachyonVolumeSlider::new(
        mtm,
        frame,
        clamp_volume_scalar(pref.volume as f64, MAX_VOLUME),
        MAX_VOLUME,
        pref.muted,
    );
    slider.set_tag_str(app_key);
    slider.set_target_action(target, action);
    slider
}

/// Synchronizes a `TachyonVolumeSlider` to `pref` without interrupting an active drag.
pub fn sync_volume_slider(slider: &TachyonVolumeSlider, pref: VolumePref) {
    if slider.is_dragging() {
        return;
    }
    slider.set_value(clamp_volume_scalar(pref.volume as f64, MAX_VOLUME));
    slider.set_muted(pref.muted);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn mixer_config_path_prefers_canonical_and_falls_back_to_legacy() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "tachyon-notch-vol-test-{}-{id}",
            std::process::id()
        ));
        let canonical = root.join("TachyonMixer").join("config.json");
        let legacy = root.join("FeatherMixer").join("config.json");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();

        // Neither exists -> None
        assert_eq!(
            VolumeBridge::resolve_config_path(canonical.clone(), legacy.clone()),
            None
        );

        // Only legacy exists -> falls back cleanly to legacy FeatherMixer config
        fs::write(&legacy, b"{}").unwrap();
        assert_eq!(
            VolumeBridge::resolve_config_path(canonical.clone(), legacy.clone()),
            Some(legacy.clone())
        );

        // Once TachyonMixer config exists -> prefers canonical
        fs::create_dir_all(canonical.parent().unwrap()).unwrap();
        fs::write(&canonical, b"{}").unwrap();
        assert_eq!(
            VolumeBridge::resolve_config_path(canonical.clone(), legacy.clone()),
            Some(canonical)
        );

        let _ = fs::remove_dir_all(&root);
    }
}
