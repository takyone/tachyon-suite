//! Shared Tachyon Suite IPC, distributed notification, and canonical project URL constants.

/// Canonical reverse-DNS bundle prefix for Tachyon Suite applications.
pub const SUITE_BUNDLE_PREFIX: &str = "dev.takyone";

/// Distributed notification posted by TachyonMixer when per-app volume/mute state changes.
pub const MIXER_STATE_CHANGED_NOTIF: &str = "dev.takyone.tachyon-mixer.stateChanged";

/// Distributed notification sent to TachyonMixer to adjust a target app's volume/mute state.
pub const MIXER_SET_VOLUME_NOTIF: &str = "dev.takyone.tachyon-mixer.setVolume";

/// Legacy distributed notification name for pre-rename FeatherMixer state updates.
pub const LEGACY_MIXER_STATE_CHANGED_NOTIF: &str = "com.takyone.feather-mixer.stateChanged";

/// Legacy distributed notification name for pre-rename FeatherMixer volume commands.
pub const LEGACY_MIXER_SET_VOLUME_NOTIF: &str = "com.takyone.feather-mixer.setVolume";

/// Distributed notification broadcast across Tachyon Suite apps when suite language changes.
pub const SUITE_LANGUAGE_CHANGED_NOTIF: &str = "dev.takyone.tachyon.languageChanged";

/// GitHub Sponsors link shown in suite UIs.
pub const SPONSOR_URL: &str = "https://github.com/sponsors/takyone";

/// Canonical Tachyon Suite repository URL.
pub const REPO_URL: &str = "https://github.com/takyone/tachyon-suite";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_suite_contract() {
        assert_eq!(SUITE_BUNDLE_PREFIX, "dev.takyone");
        assert!(MIXER_STATE_CHANGED_NOTIF.starts_with(SUITE_BUNDLE_PREFIX));
        assert!(MIXER_SET_VOLUME_NOTIF.starts_with(SUITE_BUNDLE_PREFIX));
        assert!(SUITE_LANGUAGE_CHANGED_NOTIF.starts_with(SUITE_BUNDLE_PREFIX));
        assert_eq!(
            LEGACY_MIXER_STATE_CHANGED_NOTIF,
            "com.takyone.feather-mixer.stateChanged"
        );
        assert_eq!(
            LEGACY_MIXER_SET_VOLUME_NOTIF,
            "com.takyone.feather-mixer.setVolume"
        );
        assert_eq!(SPONSOR_URL, "https://github.com/sponsors/takyone");
        assert_eq!(REPO_URL, "https://github.com/takyone/tachyon-suite");
    }
}
