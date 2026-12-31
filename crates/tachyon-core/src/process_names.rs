//! Shared WebKit / browser helper display-name cleanup and Tachyon/legacy self-bundle detection.

const WEBKIT_HELPER_SUFFIXES: &[&str] = &[
    " グラフィックスとメディア",
    "\u{3000}グラフィックスとメディア",
    "のウェブコンテンツ",
    " ネットワーク",
    "\u{3000}ネットワーク",
    " Graphics and Media",
    " Web Content",
    " Networking",
];

const TACHYON_BUNDLE_PREFIX: &str = "dev.takyone.tachyon-";
const LEGACY_FEATHER_BUNDLE_PREFIX: &str = "com.takyone.feather-";

/// Strips macOS localized Japanese and English WebKit / Safari XPC helper suffixes
/// so host application names render cleanly across Notch, Mixer, and Hub.
pub fn clean_browser_helper_display_name(raw: &str) -> String {
    let mut current = raw.trim();
    if current.is_empty() {
        return String::new();
    }

    loop {
        let mut stripped_any = false;
        for suffix in WEBKIT_HELPER_SUFFIXES {
            if let Some(prefix) = current.strip_suffix(suffix) {
                let candidate = prefix.trim();
                if !candidate.is_empty() {
                    current = candidate;
                    stripped_any = true;
                    break;
                }
            }
        }
        if !stripped_any {
            break;
        }
    }

    current.to_string()
}

/// Returns `true` when `bundle_id` belongs to a Tachyon Suite app (`dev.takyone.tachyon-*`)
/// or a legacy Feather app (`com.takyone.feather-*`), preventing Notch and Mixer from
/// capturing their own UI processes.
pub fn is_tachyon_or_legacy_bundle_id(bundle_id: &str) -> bool {
    let trimmed = bundle_id.trim();
    has_non_empty_ascii_prefix(trimmed, TACHYON_BUNDLE_PREFIX)
        || has_non_empty_ascii_prefix(trimmed, LEGACY_FEATHER_BUNDLE_PREFIX)
}

fn has_non_empty_ascii_prefix(value: &str, prefix: &str) -> bool {
    value.len() > prefix.len()
        && value.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_browser_helper_display_name_strips_jp_and_en_webkit_suffixes() {
        assert_eq!(
            clean_browser_helper_display_name("Safari グラフィックスとメディア"),
            "Safari"
        );
        assert_eq!(
            clean_browser_helper_display_name("Safariのウェブコンテンツ"),
            "Safari"
        );
        assert_eq!(
            clean_browser_helper_display_name("Safari ネットワーク"),
            "Safari"
        );
        assert_eq!(
            clean_browser_helper_display_name("Safari Graphics and Media"),
            "Safari"
        );
        assert_eq!(
            clean_browser_helper_display_name("YT Music Web Content"),
            "YT Music"
        );
        assert_eq!(
            clean_browser_helper_display_name("Safari Technology Preview Networking"),
            "Safari Technology Preview"
        );
        assert_eq!(
            clean_browser_helper_display_name("  AI Studio   Graphics and Media  "),
            "AI Studio"
        );
        assert_eq!(clean_browser_helper_display_name("Firefox"), "Firefox");
        assert_eq!(clean_browser_helper_display_name("   "), "");
        // Standalone suffix should not collapse to empty string.
        assert_eq!(
            clean_browser_helper_display_name(" Web Content"),
            "Web Content"
        );
    }

    #[test]
    fn is_tachyon_or_legacy_bundle_id_recognizes_suite_and_legacy_apps() {
        assert!(is_tachyon_or_legacy_bundle_id("dev.takyone.tachyon-hub"));
        assert!(is_tachyon_or_legacy_bundle_id("dev.takyone.tachyon-notch"));
        assert!(is_tachyon_or_legacy_bundle_id("dev.takyone.tachyon-bar"));
        assert!(is_tachyon_or_legacy_bundle_id("dev.takyone.tachyon-mixer"));
        assert!(is_tachyon_or_legacy_bundle_id("com.takyone.feather-hub"));
        assert!(is_tachyon_or_legacy_bundle_id("com.takyone.feather-notch"));
        assert!(is_tachyon_or_legacy_bundle_id("com.takyone.feather-bar"));
        assert!(is_tachyon_or_legacy_bundle_id("com.takyone.feather-mixer"));
        assert!(is_tachyon_or_legacy_bundle_id("com.takyone.feather-cast"));

        assert!(!is_tachyon_or_legacy_bundle_id("dev.takyone.tachyon-"));
        assert!(!is_tachyon_or_legacy_bundle_id("com.takyone.feather-"));
        assert!(!is_tachyon_or_legacy_bundle_id("com.apple.Safari"));
        assert!(!is_tachyon_or_legacy_bundle_id(""));
    }
}
